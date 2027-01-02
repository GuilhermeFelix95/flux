//! Arranjo da janela: sidebar, abas e painéis.

use crate::{blocks::updates::update_notice, update::Updater};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use flux_protocol::{AgentState, MemoryScope, QuestionResponse, Workspace, tr, trf};
use gpui_kit::component::{
    Theme as KitTheme, ThemeMode,
    input::{EditorState, Input, InputEvent, InputState, Position as InputPosition, TextareaState},
    tooltip::Tooltip,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

mod actions;
mod attention;
mod bot_form;
mod bot_work;
mod bots_hub;
mod bots_page;
pub(crate) mod dictation;
mod github;
pub(crate) use github::github_review_cards;
mod header;
pub(crate) mod line_note;
mod panes;
mod pets;
mod quote;
pub(crate) fn is_attention_alert(window: AnyWindowHandle) -> bool {
    window.downcast::<attention::AttentionAlert>().is_some()
}
mod docks;
pub(crate) mod exit;
mod first_run;
mod mention_keys;
mod rail_flyout;
pub(crate) mod right_panel;
mod sidebar;
mod slots;

use docks::{Edge, FloatDrag, FloatLayer};
use mention_keys::{MentionKey, capture_mention_keys};
use right_panel::{RightPanelFocus, RightPanelMode, resolve_mode, sanitize_persisted_modes};

use crate::blocks::chips::{Known, sync_chips};
use crate::blocks::mascot::{MascotMood, MascotView, derive_assistant_mood};
use slots::{PaneDrag, RegionDrag, RegionTarget, ReviewPlace, SidebarSide, TabbarEdge};

use crate::{
    blocks::{
        assistant, attachments,
        chat::{
            Composer, MentionItem, apply_mention, chat, composer_mention, mention_child_index,
            mention_items_for, plugin_mention_candidates, project_mention_candidates,
            provider_icon, provider_label,
        },
        credentials::CredentialDraft,
        diff_card::diff_card_view,
        env_card::env_card,
        git_actions::{CommitForm, git_actions},
        onboarding::Onboarding,
        palette::{PaletteAction, build_palette_items, palette_modal},
        plugin_ui::{collect_input_specs, plugin_block_view},
        question::{QuestionDraft, QuestionState},
        review::diff_modal_view,
        settings::{FluxForm, SettingsSection, settings_view},
        terminal::terminal,
        vault::{self, VaultForm},
    },
    components::{
        ButtonKind, backdrop, button, dialog, icon, icon_button, row, square, state_glyph,
    },
    keys::{self, Key},
    motion,
    prefs::UiPrefs,
    state::{Store, Tab},
    theme::{
        DARK, FONT_SIZE_DEFAULT, LIGHT, LINE_HEIGHT, MONO_FONT, Theme, UI_FONT, clamp_font_size,
        normalize_font_family, resolved_font_family,
    },
};

pub const TERMINAL_CONTEXT: &str = "Terminal";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ThemePref {
    System,
    Dark,
    Light,
}

impl ThemePref {
    fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "system" => Self::System,
            "light" => Self::Light,
            _ => Self::Dark,
        }
    }
}

fn builtin_theme(pref: ThemePref, window: &Window) -> Theme {
    let dark = match pref {
        ThemePref::Dark => true,
        ThemePref::Light => false,
        ThemePref::System => matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    };
    if dark { DARK } else { LIGHT }
}

/// O tema escolhido, para janelas que vivem fora da principal.
pub(crate) fn saved_theme(window: &Window) -> Theme {
    let pref = UiPrefs::load().theme;
    let pref = pref.as_deref().map(ThemePref::from_str);
    builtin_theme(pref.unwrap_or(ThemePref::Dark), window)
}

fn set_kit_mode(theme: Theme, window: &mut Window, cx: &mut App) {
    let mode = if theme.dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    KitTheme::change(mode, Some(window), cx);
    // O editor usa as cores do painel, sem a faixa escura atrás dos números de linha.
    KitTheme::update(cx, |kit| {
        let mut highlight = (*kit.highlight_theme).clone();
        let color = |value: u32| Some(Hsla::from(rgb(value)));
        highlight.style.editor_background = color(theme.pane);
        highlight.style.editor_gutter_background = color(theme.pane);
        highlight.style.editor_active_line = color(theme.hover);
        highlight.style.editor_line_number = color(theme.mut_);
        highlight.style.editor_active_line_number = color(theme.fg);
        kit.highlight_theme = std::sync::Arc::new(highlight);
    });
}

#[derive(Clone)]
enum ConfirmAction {
    DeleteThread(String),
    Rewind {
        thread_id: String,
        turn: u32,
    },
    Revert {
        thread_id: String,
        turn: u32,
    },
    RemoveWorkspace(String),
    RemoveProject(String),
    /// Aviso sem ação: só fecha o modal.
    Dismiss,
    RestartDaemonForUiAuth,
}

#[derive(Clone)]
struct ConfirmModal {
    title: &'static str,
    detail: &'static str,
    confirm_label: &'static str,
    destructive: bool,
    action: ConfirmAction,
}

/// O que foi fechado e ainda está esmaecendo.
#[derive(Default)]
struct Leaving {
    confirm: exit::Linger<ConfirmModal>,
    worktree: exit::Linger<String>,
    unsaved: exit::Linger<()>,
    tab_menu: exit::Linger<(String, Point<Pixels>)>,
    bot_panel: exit::Linger<bool>,
    config: exit::Linger<(String, String)>,
    env: exit::Linger<()>,
    rail: exit::Linger<(String, f32)>,
}

pub struct Shell {
    /// Primeiro acesso em andamento; cobre a janela.
    pub(crate) onboarding: Option<Onboarding>,
    /// `RefCell`: várias telas são montadas com `&self`.
    leaving: std::cell::RefCell<Leaving>,
    /// Algo está em movimento neste quadro e pede o próximo.
    moving: std::cell::Cell<bool>,
    sidebar_fold: Option<(String, Instant)>,
    pub(crate) store: Entity<Store>,
    updater: Entity<Updater>,
    theme_pref: ThemePref,
    theme: Theme,
    theme_bg: Option<(PathBuf, f32)>,
    /// Carimbo de cada imagem de fundo já desenhada, para recarregar a que mudou.
    theme_bg_stamps: std::collections::HashMap<PathBuf, u64>,
    font_family: String,
    font_size: f32,
    prefs: UiPrefs,
    saved_prefs_rev: u64,
    focus: FocusHandle,
    /// Sobra de rolagem menor que uma linha.
    scroll: f32,
    collapsed: bool,
    sidebar_width: f32,
    sidebar_anim: u64,
    sidebar_animate: bool,
    usage_open: bool,
    dictation: Option<dictation::Dictation>,
    dictation_id: u64,
    voice_download: Option<crate::speech::VoiceModel>,
    voice_download_error: Option<(crate::speech::VoiceModel, String)>,
    usage_closing: bool,
    usage_close_gen: u64,
    usage_anim: u64,
    usage_closed_at: Option<Instant>,
    pub(crate) settings_open: bool,
    settings_anim: u64,
    settings_section: SettingsSection,
    settings_section_anim: u64,
    review_open: bool,
    /// Projeto cujo estado do painel direito está na tela.
    panel_project: Option<String>,
    review_opening: bool,
    review_open_gen: u64,
    review_closing: bool,
    review_close_gen: u64,
    review_anim: u64,
    review_animate: bool,
    review_width: f32,
    review_place: ReviewPlace,
    review_height: f32,
    /// Borda sendo arrastada: qual, posição inicial do mouse e tamanho inicial.
    drag: Option<(Edge, f32, f32)>,
    /// Arraste de painel flutuante (atualiza só `float_layer`, sem re-renderizar o `Shell`).
    float_drag: Option<FloatDrag>,
    float_layer: Entity<FloatLayer>,
    /// Arraste de painéis (reordenar), abas para painéis ou docking do Review.
    pane_drag: Option<PaneDrag>,
    /// Lado da sidebar (`Left` | `Right`) e borda da barra de abas (`Top` | `Bottom`).
    sidebar_side: SidebarSide,
    tabbar_edge: TabbarEdge,
    /// Arraste de região (sidebar esquerda ↔ direita ou tabbar topo ↔ base).
    region_drag: Option<(RegionDrag, Option<RegionTarget>)>,
    /// Arma o movimento nativo da janela no `mouse_down` vazio da barra e só inicia no `mouse_move`.
    tabbar_move_armed: bool,
    /// Toast discreto exibido após o kill-switch `Ctrl+Alt+Shift+R`.
    kill_switch_toast: bool,
    /// Coalesce de frames durante arraste para evitar flood de 500–1000Hz do mouse.
    last_drag_tick: Option<Instant>,
    /// Painel com o menu "Mover" aberto.
    panel_menu: Option<String>,
    file_search: Entity<InputState>,
    file_tree: std::rc::Rc<std::cell::RefCell<crate::blocks::review::FileTree>>,
    _file_search_sub: Subscription,
    file_editor: Entity<EditorState>,
    _file_editor_sub: Subscription,
    editor_target: Option<(String, String)>,
    editor_syncing: bool,
    save_as_input: Entity<InputState>,
    _save_as_sub: Subscription,
    pub(crate) save_as_target: Option<(String, String)>,
    close_modal_open: bool,
    close_modal_anim: u64,
    close_modal_focus: FocusHandle,
    allow_window_close: bool,
    worktree_modal: Option<String>,
    worktree_input: Entity<InputState>,
    worktree_setup_input: Entity<InputState>,
    worktree_anim: u64,
    palette_open: bool,
    palette_closing: bool,
    palette_close_gen: u64,
    palette_anim: u64,
    palette_idx: usize,
    palette_input: Entity<InputState>,
    _palette_sub: Subscription,
    pub(crate) account_base: String,
    account_input: Entity<InputState>,
    pub(crate) flux_form: FluxForm,
    github_input: Entity<InputState>,
    pub(crate) github_form_open: bool,
    confirm: Option<ConfirmModal>,
    confirm_anim: u64,
    new_open: bool,
    new_closing: bool,
    new_close_gen: u64,
    new_anim: u64,
    new_cli_step: bool,
    new_closed_at: Option<Instant>,
    new_anchor_x: Option<f32>,
    diff_card_anim: u64,
    /// O card segue montado enquanto a animação de recolher termina.
    diff_card_closing: bool,
    env_card_open: bool,
    env_card_anim: u64,
    /// Conversa vazia com a chave Worktree ligada, ainda sem branch escolhida.
    worktree_pick: Option<String>,
    /// Clique no marcador logo após fechar por fora não reabre o seletor.
    env_closed_at: Option<std::time::Instant>,
    diff_modal_open: bool,
    diff_modal_anim: u64,
    composers: HashMap<String, Composer>,
    /// Conversas na tela no último desenho, para levar ao fim as que voltam.
    shown_chats: Vec<String>,
    /// Nó do fio com as ações abertas: (thread, turno).
    pub(crate) open_turn: Option<(String, u32)>,
    /// Popover aberto de modelo/effort no composer: (thread, config_id).
    pub(crate) open_config: Option<(String, String)>,
    /// Provedor sendo navegado na coluna esquerda do seletor (sem trocar a thread até escolher).
    pub(crate) browse_provider: Option<String>,
    /// Orquestrador sendo visualizado na coluna esquerda do seletor (sem ativar até clicar `Ativar`).
    pub(crate) browse_orchestrator: Option<String>,
    /// Aba em modo de renomeação inline (duplo clique na barra de abas).
    renaming_tab: Option<String>,
    /// Conversa focada quando a renomeação começou; trocar de conversa a encerra.
    renaming_from: Option<Option<String>>,
    /// Menu de contexto da aba: id e posição do clique direito.
    tab_menu: Option<(String, Point<Pixels>)>,
    /// Workspace dono do rascunho do commit.
    commit_ws: Option<String>,
    commit_open: bool,
    commit_message: Entity<TextareaState>,
    commit_branch: Entity<InputState>,
    /// Comentário aberto numa linha do diff.
    line_note: Option<line_note::LineNote>,
    line_note_input: Entity<InputState>,
    github_ui: github::GithubUi,
    gh_input: Entity<TextareaState>,
    _line_note_sub: Subscription,
    identity_name: Entity<InputState>,
    identity_email: Entity<InputState>,
    /// A sugestão entra uma vez: apagar o campo não a traz de volta.
    identity_prefilled: bool,
    /// Número do PR aguardando confirmação de merge.
    pub(crate) confirm_merge: Option<u64>,
    rename_tab_input: Entity<InputState>,
    _rename_tab_sub: Subscription,
    pub(crate) config_anim: u64,
    pub(crate) config_closed_at: Option<Instant>,
    pub(crate) open_thoughts: HashSet<String>,
    pub(crate) open_activities: HashSet<String>,
    /// A lista do chat permanece acessível mesmo após dispensar a barra lateral.
    /// Conversa do subagente aberta em janela, e o estado da animação dela.
    pub(crate) agent_window: Option<String>,
    agent_window_closing: bool,
    /// Painel da barra recolhida, e o contador que cancela o fechamento dele.
    rail_flyout: Option<rail_flyout::RailFlyout>,
    rail_flyout_gen: u64,
    agent_window_anim: u64,
    /// Os botões da janela estão no topo de um painel de plugin à direita.
    controls_in_dock: bool,
    /// Redução de animações contínuas (preferência do usuário ou do SO).
    pub(crate) reduced_motion: bool,
    /// Visibilidade e ativação reais da janela informadas pelos observers do GPUI.
    pub(crate) window_visible: bool,
    pub(crate) window_active: bool,
    _window_vis_sub: Subscription,
    /// Entidades em cache das animações contínuas, dirigidas por timer único coordenado (~20 FPS).
    pub(crate) assistant_mascot: Entity<MascotView>,
    continuous_anim_task: Option<Task<()>>,
    continuous_anim_start: Instant,
    pub(crate) continuous_anim_ticks: u64,
    _window_act_sub: Subscription,
    _attention_sub: Subscription,
    _computer_sub: Subscription,
    floating_ok: bool,
    attention_popup: Option<WindowHandle<attention::AttentionAlert>>,
    /// Botão flutuante de parar, aberto enquanto o agente usa a tela.
    computer_float: Option<crate::computer_float::Float>,
    attention_opening: bool,
    alert_keys: HashSet<String>,
    alert_seen: HashSet<String>,
    pub(crate) reduced_motion_focus: FocusHandle,
    #[cfg(test)]
    pub(crate) force_window_active: Option<bool>,
    #[cfg(test)]
    pub(crate) shell_render_count: u64,
    pub(crate) model_search: Entity<InputState>,
    /// Barra de endereço, foco e área desenhada do painel Navegador.
    pub(crate) browser_url: Entity<InputState>,
    pub(crate) browser_focus: FocusHandle,
    browser_image: Option<Arc<RenderImage>>,
    pub(crate) browser_area: Rc<Cell<Bounds<Pixels>>>,
    /// Último modo do painel direito salvo por projeto (`project_id -> "files" | "browser" | "terminal"`).
    right_panel_modes: std::collections::BTreeMap<String, String>,
    /// Projeto exibindo `Escolha inicial` temporariamente pelo ícone `grid` sem sobrescrever a preferência salva.
    right_panel_picker_for: Option<String>,
    /// Projeto exibindo o Navegador temporariamente (ex.: `@flux-browser`) sem sobrescrever a preferência salva.
    browser_temp_for: Option<String>,
    /// Modo em memória quando nenhum projeto está selecionado.
    fallback_right_mode: RightPanelMode,
    /// Foco dedicado ao terminal da sidebar direita.
    sidebar_terminal_focus: FocusHandle,
    /// Focos de teclado dos cards de escolha inicial e ações de indisponibilidade do Navegador.
    right_panel_focus: RightPanelFocus,
    _search_sub: Subscription,
    mention_idx: usize,
    mention_anim: u64,
    mention_scroll: ScrollHandle,
    /// Bot escolhido na página Bots; `None` é o Flux Bot.
    bot_page: Option<String>,
    /// Painel do navegador na conversa de um bot; separado do painel dos projetos.
    bot_browser_open: bool,
    /// Aba focada já trazida para a área visível.
    mention_was_open: bool,
    mention_dismissed: Option<String>,
    pub(crate) confirm_delete_orch: Option<String>,
    pub(crate) confirm_delete_plugin: Option<String>,
    last_sent_turn: Option<(String, usize)>,
    pub(crate) plugin_inputs: HashMap<String, (Entity<InputState>, Subscription)>,
    pub(crate) question_drafts: HashMap<String, QuestionDraft>,
    pub(crate) credential_drafts: HashMap<String, CredentialDraft>,
    draft_attachments: HashMap<String, Vec<flux_protocol::ChatAttachment>>,
    pub(crate) preview_attachment: Option<flux_protocol::ChatAttachment>,
    /// Estado da visão opcional do assistente global Flux e do popover de memória.
    pub(crate) assistant_open: bool,
    /// Na central: conversa de um bot (`true`) ou o chat com todos.
    bot_chat_open: bool,
    bots_task: Entity<InputState>,
    /// Projeto marcado com `#` no chat com todos.
    bots_project: Option<String>,
    bots_menu: Option<bots_hub::BotsMenu>,
    bots_scroll: ScrollHandle,
    /// Conversas de bot com o histórico anterior aberto.
    show_older: HashSet<String>,
    /// Bichos animados em cena, um por lugar.
    pets: std::cell::RefCell<HashMap<String, Entity<crate::blocks::pet::PetView>>>,
    bot_form: Option<bot_form::BotForm>,
    bot_work_panel: Option<bot_work::BotWorkPanel>,
    bot_name: Entity<InputState>,
    bot_role: Entity<InputState>,
    bot_instructions: Entity<TextareaState>,
    bot_memory: Entity<TextareaState>,
    bots_version: u64,
    _bots_sub: Subscription,
    pub(crate) bookmarks_open: bool,
    pub(crate) assistant_tasks_open: bool,
    pub(crate) memory_open: bool,
    pub(crate) memory_scope: MemoryScope,
    pub(crate) memory_input: Entity<InputState>,
    _memory_input_sub: Subscription,
    pub(crate) memory_edit_id: Option<String>,
    pub(crate) memory_edit_input: Entity<InputState>,
    _memory_edit_sub: Subscription,
    pub(crate) vault_open: bool,
    pub(crate) vault_clear_pending: bool,
    pub(crate) vault_form: VaultForm,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = cx.new(Store::new);
        cx.observe(&store, |this, store, cx| {
            this.maybe_start_onboarding(&store, cx);
            let rev = store.read(cx).prefs_rev;
            if rev != this.saved_prefs_rev {
                this.saved_prefs_rev = rev;
                this.persist_prefs(cx);
            }
            cx.notify();
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let prefs = UiPrefs::load();
        store.update(cx, |s, _| {
            s.places = prefs.places.clone();
            s.open_blocks = prefs.open_blocks.clone();
            s.workspace = prefs.workspace.clone();
            s.preferred_active = prefs.active.clone();
            s.preferred_orchestrator = prefs.active_orchestrator.clone();
            s.thread_orchestrators = prefs.thread_orchestrators.clone().into_iter().collect();
            s.pane_count = if prefs.pane_count > 0 {
                prefs.pane_count.clamp(1, 4)
            } else if prefs.split {
                2
            } else {
                1
            };
            s.pane_slots = prefs.pane_slots.clone();
            s.sidebar_terminals = prefs.sidebar_terminals.clone();
            s.assistant_thread_id = prefs.assistant_thread_id.clone();
            s.memory_enabled = prefs.memory_context_opt_in;
        });
        let right_panel_modes = sanitize_persisted_modes(&prefs.right_panel_modes);
        let collapsed = prefs.collapsed;
        let sidebar_width = prefs
            .sidebar_width
            .unwrap_or(docks::SIDEBAR_DEFAULT)
            .clamp(docks::SIDEBAR_MIN, docks::SIDEBAR_MAX);
        let review_open = prefs.review_open;
        let review_width = prefs.review_width.unwrap_or(440.).max(320.);
        let review_place = ReviewPlace::parse(prefs.review_place.as_deref());
        let review_height = prefs.review_height.unwrap_or(260.);
        let sidebar_side = SidebarSide::parse(prefs.sidebar_side.as_deref());
        let tabbar_edge = TabbarEdge::parse(prefs.tabbar_edge.as_deref());
        let theme_pref = prefs
            .theme
            .as_deref()
            .map(ThemePref::from_str)
            .unwrap_or(ThemePref::Dark);
        let font_family = normalize_font_family(prefs.font_family.as_deref());
        let font_size = prefs
            .font_size
            .map(clamp_font_size)
            .unwrap_or(FONT_SIZE_DEFAULT);
        let reduced_motion = prefs
            .reduced_motion
            .unwrap_or_else(motion::detect_os_reduced_motion);
        cx.set_reduce_motion(reduced_motion);
        let theme = builtin_theme(theme_pref, window);
        let window_visible = window.is_visible();
        let window_active = window.is_window_active();
        let _window_vis_sub = cx.observe_window_visibility(window, |this, vis, window, cx| {
            this.window_visible = vis.is_visible();
            this.sync_continuous_animations(window, cx);
            cx.notify();
        });
        let _window_act_sub = cx.observe_window_activation(window, |this, window, cx| {
            this.window_active = window.is_window_active();
            this.sync_attention(window, cx);
            this.sync_continuous_animations(window, cx);
            cx.notify();
        });
        let _attention_sub = cx.observe_in(&store, window, |this, _, window, cx| {
            this.sync_attention(window, cx);
        });
        let _computer_sub = cx.observe(&store, |this, _, cx| this.sync_computer(cx));
        let assistant_mascot = cx.new(|_| MascotView::new(32.0, theme));
        let reduced_motion_focus = cx.focus_handle().tab_stop(true);
        set_kit_mode(theme, window, cx);
        let model_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("Buscar modelo…", "Search model…"))
        });
        let _search_sub = cx.subscribe(&model_search, |_, _, _: &InputEvent, cx| cx.notify());
        let flux_form = FluxForm {
            use_key: false,
            provider: "openai",
            key: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(tr!("Chave de API", "API key"))
            }),
            url: cx.new(|cx| InputState::new(window, cx).placeholder("https://…/v1")),
            filter: cx.new(|cx| {
                InputState::new(window, cx).placeholder(tr!("Buscar modelo…", "Search model…"))
            }),
            scroll: Default::default(),
        };
        cx.subscribe(&flux_form.filter, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        cx.subscribe_in(&flux_form.key, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.flux_form.submit(&this.store, window, cx);
            }
        })
        .detach();
        let browser_url = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "Digite um endereço ou arquivo",
                "Enter an address or file"
            ))
        });
        cx.subscribe_in(
            &browser_url,
            window,
            |this: &mut Self, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let url = input.read(cx).value().to_string();
                    if !url.trim().is_empty() {
                        window.focus(&this.browser_focus, cx);
                        this.store.update(cx, |s, cx| {
                            s.browser_navigate("open", &url);
                            cx.notify();
                        });
                    }
                }
            },
        )
        .detach();
        let bots_task = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "Peça algo…  # escolhe o projeto, @ chama um bot",
                "Ask something…  # picks the project, @ calls a bot"
            ))
        });
        let _bots_sub = cx.subscribe_in(
            &bots_task,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::Change => this.bots_typed(cx),
                InputEvent::PressEnter { .. } => this.send_to_bots(window, cx),
                _ => {}
            },
        );
        let bot_name =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr!("Nome do bot", "Bot name")));
        let bot_role = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "O que ele entrega, em uma frase",
                "What it delivers, in one sentence"
            ))
        });
        let bot_instructions = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(tr!(
                    "Fontes, como entregar e o que exige aprovação",
                    "Sources, how to deliver and what needs approval"
                ))
                .soft_wrap(true)
                .auto_grow(3, 8)
        });
        let bot_memory = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(tr!(
                    "O bot anota aqui o que aprende",
                    "The bot writes what it learns here"
                ))
                .soft_wrap(true)
                .auto_grow(2, 8)
        });
        let rename_tab_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr!("Nome da aba…", "Tab name…")));
        let _rename_tab_sub = cx.subscribe_in(
            &rename_tab_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.commit_tab_rename(window, cx);
                }
            },
        );
        // Campo desmontado (popover fechado, aba trocada/fechada) deixaria o foco órfão
        // e as teclas sem destino: devolve à raiz.
        cx.on_focus_lost(window, |this: &mut Self, window, cx| {
            this.renaming_tab = None;
            this.focus.focus(window, cx);
            cx.notify();
        })
        .detach();
        let commit_message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(tr!("Mensagem do commit", "Commit message"))
                .soft_wrap(true)
                .auto_grow(2, 6)
        });
        let commit_branch = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "Nova branch (opcional, necessária para PR)",
                "New branch (optional, needed for PR)"
            ))
        });
        let line_note_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "O que o agente deve mudar nesta linha?",
                "What should the agent change on this line?"
            ))
        });
        let _line_note_sub = cx.subscribe_in(
            &line_note_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.send_line_note(window, cx);
                }
            },
        );
        let identity_name =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr!("Seu nome", "Your name")));
        let identity_email =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr!("Seu e-mail", "Your email")));
        let account_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "Apelido da conta (ex.: trabalho)",
                "Account nickname (e.g. work)"
            ))
        });
        let github_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "https://github.com/usuario/repositorio",
                "https://github.com/user/repository"
            ))
        });
        let memory_input = cx
            .new(|cx| InputState::new(window, cx).placeholder(tr!("Adicionar nota…", "Add note…")));
        let _memory_input_sub = cx.subscribe_in(
            &memory_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_new_memory(window, cx);
                }
            },
        );
        let memory_edit_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr!("Editar nota…", "Edit note…")));
        let _memory_edit_sub = cx.subscribe_in(
            &memory_edit_input,
            window,
            |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && let Some(edit_id) = this.memory_edit_id.take()
                {
                    let next = input.read(cx).value().to_string();
                    this.store.update(cx, |s, _| {
                        s.update_memory(edit_id, next, true);
                    });
                    cx.notify();
                }
            },
        );
        let vault_form = VaultForm::new(window, cx);
        let file_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!("Filtrar arquivos…", "Filter files…"))
        });
        let _file_search_sub = cx.subscribe(&file_search, |this, input, event: &InputEvent, cx| {
            // Digitar na busca traz a árvore para a frente do arquivo aberto.
            if matches!(event, InputEvent::Change) && !input.read(cx).value().is_empty() {
                this.store.update(cx, |s, _| s.browsing_files = true);
            }
            cx.notify();
        });
        let file_editor = cx.new(|cx| EditorState::new(window, cx).line_number(true));
        let _file_editor_sub = cx.subscribe(&file_editor, |this, input, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) || this.editor_syncing {
                return;
            }
            let Some((ws, path)) = this.editor_target.clone() else {
                return;
            };
            let text = input.read(cx).value().to_string();
            this.store.update(cx, |s, _| {
                s.update_draft(&ws, &path, text);
            });
            cx.notify();
        });
        let save_as_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr!("Caminho do novo arquivo…", "New file path…"))
        });
        let _save_as_sub = cx.subscribe_in(
            &save_as_input,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && let Some((ws, path)) = this.save_as_target.clone()
                {
                    this.confirm_save_as(&ws, &path, cx);
                }
            },
        );
        let worktree_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "Nome da worktree (ex.: feat/login)",
                "Worktree name (e.g. feat/login)"
            ))
        });
        let worktree_setup_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "Comando de preparação (opcional, ex.: npm ci)",
                "Setup command (optional, e.g. npm ci)"
            ))
        });
        let palette_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "Buscar comando, workspace, aba ou arquivo…",
                "Search command, workspace, tab or file…"
            ))
        });
        let _palette_sub = cx.subscribe_in(
            &palette_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.palette_idx = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.execute_selected_palette(window, cx);
                }
                _ => {}
            },
        );
        let shell_entity = cx.entity();
        let shell_weak = shell_entity.downgrade();
        let store_for_float = store.clone();
        let float_layer = cx.new(|cx| {
            cx.observe(&store_for_float, |_, _, cx| cx.notify())
                .detach();
            cx.observe(&shell_entity, |_, _, cx| cx.notify()).detach();
            FloatLayer {
                shell: shell_weak,
                pos: None,
            }
        });
        let updater = cx.new(|_| Updater::new());
        cx.observe(&updater, |_, _, cx| cx.notify()).detach();
        if !cfg!(test) {
            updater.update(cx, |u, cx| u.check(true, cx));
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(6 * 60 * 60))
                        .await;
                    let checked = this.update(cx, |shell, cx| {
                        shell.store.update(cx, |store, _| store.github_check());
                    });
                    if checked.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        Self {
            store,
            updater,
            theme_pref,
            theme,
            theme_bg: None,
            theme_bg_stamps: Default::default(),
            font_family,
            font_size,
            prefs,
            saved_prefs_rev: 0,
            focus,
            scroll: 0.,
            collapsed,
            sidebar_width,
            sidebar_anim: 0,
            sidebar_animate: false,
            leaving: Default::default(),
            moving: Default::default(),
            sidebar_fold: None,
            usage_open: false,
            dictation: None,
            dictation_id: 0,
            voice_download: None,
            voice_download_error: None,
            usage_closing: false,
            usage_close_gen: 0,
            usage_anim: 0,
            usage_closed_at: None,
            settings_open: false,
            settings_anim: 0,
            settings_section: SettingsSection::General,
            settings_section_anim: 0,
            review_open,
            panel_project: None,
            review_opening: false,
            review_open_gen: 0,
            review_closing: false,
            review_close_gen: 0,
            review_anim: 0,
            review_animate: false,
            review_width,
            review_place,
            review_height,
            drag: None,
            float_drag: None,
            float_layer,
            pane_drag: None,
            sidebar_side,
            tabbar_edge,
            region_drag: None,
            tabbar_move_armed: false,
            kill_switch_toast: false,
            last_drag_tick: None,
            panel_menu: None,
            file_search,
            file_tree: Default::default(),
            _file_search_sub,
            file_editor,
            _file_editor_sub,
            editor_target: None,
            editor_syncing: false,
            save_as_input,
            _save_as_sub,
            save_as_target: None,
            close_modal_open: false,
            close_modal_anim: 0,
            close_modal_focus: cx.focus_handle(),
            allow_window_close: false,
            worktree_modal: None,
            worktree_input,
            worktree_setup_input,
            worktree_anim: 0,
            palette_open: false,
            palette_closing: false,
            palette_close_gen: 0,
            palette_anim: 0,
            palette_idx: 0,
            palette_input,
            _palette_sub,
            account_base: "claude".into(),
            account_input,
            flux_form,
            github_input,
            github_form_open: false,
            confirm: None,
            confirm_anim: 0,
            new_open: false,
            new_closing: false,
            new_close_gen: 0,
            new_anim: 0,
            new_cli_step: false,
            new_closed_at: None,
            new_anchor_x: None,
            diff_card_anim: 0,
            diff_card_closing: false,
            env_card_open: false,
            env_card_anim: 0,
            worktree_pick: None,
            env_closed_at: None,
            diff_modal_open: false,
            diff_modal_anim: 0,
            composers: HashMap::new(),
            shown_chats: Vec::new(),
            open_turn: None,
            open_config: None,
            browse_provider: None,
            browse_orchestrator: None,
            renaming_tab: None,
            renaming_from: None,
            tab_menu: None,
            commit_ws: None,
            commit_open: false,
            commit_message,
            commit_branch,
            line_note: None,
            line_note_input,
            github_ui: Default::default(),
            gh_input: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder(tr!("Escreva o comentário", "Write the comment"))
                    .auto_grow(3, 10)
            }),
            _line_note_sub,
            identity_name,
            identity_email,
            identity_prefilled: false,
            confirm_merge: None,
            rename_tab_input,
            _rename_tab_sub,
            config_anim: 0,
            config_closed_at: None,
            open_thoughts: HashSet::new(),
            open_activities: HashSet::new(),
            agent_window: None,
            agent_window_closing: false,
            rail_flyout: None,
            rail_flyout_gen: 0,
            agent_window_anim: 0,
            controls_in_dock: false,
            reduced_motion,
            window_visible,
            window_active,
            _window_vis_sub,
            assistant_mascot,
            continuous_anim_task: None,
            continuous_anim_start: Instant::now(),
            continuous_anim_ticks: 0,
            _window_act_sub,
            _attention_sub,
            _computer_sub,
            floating_ok: !cfg!(test)
                && attention::floating_allowed(
                    std::env::consts::OS,
                    std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
                ),
            attention_popup: None,
            computer_float: None,
            attention_opening: false,
            alert_keys: HashSet::new(),
            alert_seen: HashSet::new(),
            reduced_motion_focus,
            #[cfg(test)]
            force_window_active: None,
            #[cfg(test)]
            shell_render_count: 0,
            model_search,
            browser_url,
            browser_focus: cx.focus_handle(),
            browser_area: Default::default(),
            browser_image: None,
            right_panel_modes,
            right_panel_picker_for: None,
            browser_temp_for: None,
            fallback_right_mode: RightPanelMode::Picker,
            sidebar_terminal_focus: cx.focus_handle(),
            right_panel_focus: RightPanelFocus::new(cx),
            _search_sub,
            mention_idx: 0,
            mention_anim: 0,
            mention_scroll: ScrollHandle::new(),
            bot_page: None,
            bot_browser_open: false,
            mention_was_open: false,
            mention_dismissed: None,
            confirm_delete_orch: None,
            confirm_delete_plugin: None,
            last_sent_turn: None,
            plugin_inputs: HashMap::new(),
            question_drafts: HashMap::new(),
            credential_drafts: HashMap::new(),
            draft_attachments: HashMap::new(),
            preview_attachment: None,
            assistant_open: false,
            bot_chat_open: true,
            bots_task,
            bots_project: None,
            bots_menu: None,
            bots_scroll: ScrollHandle::new(),
            show_older: Default::default(),
            pets: Default::default(),
            bot_form: None,
            bot_work_panel: None,
            bot_name,
            bot_role,
            bot_instructions,
            bot_memory,
            bots_version: 0,
            _bots_sub,
            bookmarks_open: false,
            assistant_tasks_open: true,
            memory_open: false,
            memory_scope: MemoryScope::Global,
            memory_input,
            _memory_input_sub,
            memory_edit_id: None,
            memory_edit_input,
            _memory_edit_sub,
            vault_open: false,
            vault_clear_pending: false,
            vault_form,
            onboarding: None,
        }
    }

    /// Escolhe um tema embutido e larga o tema de plugin.
    pub(crate) fn set_theme_pref(
        &mut self,
        pref: ThemePref,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_pref = pref;
        self.prefs.theme = Some(pref.as_str().into());
        self.prefs.plugin_theme = None;
        self.prefs.save();
        cx.notify();
    }

    /// Com um tema de plugin, o embutido vira `Sistema`: é para onde se volta se ele sumir.
    pub(crate) fn set_plugin_theme(&mut self, key: String, cx: &mut Context<Self>) {
        self.theme_pref = ThemePref::System;
        self.prefs.theme = Some(ThemePref::System.as_str().into());
        self.prefs.plugin_theme = Some(key);
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn set_language(&mut self, preference: Option<&str>, cx: &mut Context<Self>) {
        flux_protocol::i18n::set_language(preference);
        self.prefs.language = preference.map(str::to_owned);
        self.prefs.save();
        self.store.update(cx, |store, _| store.language_changed());
        cx.notify();
    }

    pub(crate) fn set_font_family(&mut self, family: String, cx: &mut Context<Self>) {
        let normalized = normalize_font_family(Some(&family));
        self.font_family = normalized.clone();
        self.prefs.font_family = Some(normalized);
        self.prefs.save();
        cx.notify();
    }

    pub(crate) fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let clamped = clamp_font_size(size);
        self.font_size = clamped;
        self.prefs.font_size = Some(clamped);
        self.prefs.save();
        cx.notify();
    }

    /// Os temas de plugin chegam do daemon depois da janela: resolve a cada desenho.
    fn sync_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let plugin = self.prefs.plugin_theme.as_deref().and_then(|key| {
            let (plugin_id, theme_id) = key.split_once('/')?;
            self.store
                .read(cx)
                .plugins
                .iter()
                .filter(|p| p.state != flux_protocol::PluginState::Disabled)
                .find(|p| p.id == plugin_id)?
                .themes
                .iter()
                .find(|t| t.id == theme_id)
                .map(|t| {
                    let bg = t.background_image.as_ref().map(|p| {
                        (
                            PathBuf::from(p),
                            t.background_opacity.unwrap_or(0.22).clamp(0.0, 1.0),
                            t.background_stamp,
                        )
                    });
                    (Theme::from_plugin(t), bg)
                })
        });
        let (theme, bg) = match plugin {
            Some((t, bg)) => (t, bg),
            None => (builtin_theme(self.theme_pref, window), None),
        };
        // A imagem fica em cache pelo caminho: uma versão nova no mesmo arquivo precisa sair dele.
        if let Some((path, _, stamp)) = &bg
            && self
                .theme_bg_stamps
                .insert(path.clone(), *stamp)
                .is_some_and(|previous| previous != *stamp)
        {
            ImageSource::from(path.clone()).remove_asset(cx);
        }
        self.theme_bg = bg.map(|(path, alpha, _)| (path, alpha));
        if theme != self.theme {
            self.theme = theme;
            set_kit_mode(theme, window, cx);
        }
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = if self.theme.dark {
            ThemePref::Light
        } else {
            ThemePref::Dark
        };
        self.set_theme_pref(next, window, cx);
    }

    pub(crate) fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    pub(crate) fn submit_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.account_input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let base = self.account_base.clone();
        self.account_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.focus.focus(window, cx);
        self.store.update(cx, |s, _| s.add_account(&base, &name));
        cx.notify();
    }

    /// Garante um `InputState` por nó `input` ativo em blocos e slots de plugin.
    fn sync_plugin_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut specs = Vec::new();
        {
            let store = self.store.read(cx);
            for blk in &store.plugin_blocks {
                if let Some(root) = &blk.root {
                    collect_input_specs(root, &blk.id, &mut specs);
                }
            }
            for (slot, (pid, root)) in &store.slot_roots {
                let target_id = format!("slot:{pid}:{}", slot.as_str());
                collect_input_specs(root, &target_id, &mut specs);
            }
        }
        let valid_keys: HashSet<&str> = specs.iter().map(|s| s.key.as_str()).collect();
        self.plugin_inputs
            .retain(|k, _| valid_keys.contains(k.as_str()));
        for spec in specs {
            if self.plugin_inputs.contains_key(&spec.key) {
                continue;
            }
            let placeholder = spec.placeholder.clone();
            let initial = spec.initial_value.clone();
            let input = cx.new(|cx| {
                let mut st = InputState::new(window, cx).placeholder(placeholder);
                if !initial.is_empty() {
                    st.set_value(initial, window, cx);
                }
                st
            });
            let block_id = spec.block_id.clone();
            let action_id = spec.action_id.clone();
            let input_ref = input.clone();
            let sub = cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let val = input_ref.read(cx).value().to_string();
                    input_ref.update(cx, |i, cx| i.set_value("", window, cx));
                    this.store.update(cx, |s, _| {
                        s.plugin_block_action(
                            &block_id,
                            &action_id,
                            serde_json::json!({"value": val, "submit": true}),
                        );
                    });
                }
            });
            self.plugin_inputs.insert(spec.key, (input, sub));
        }
    }

    pub(crate) fn open_commit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = self.store.read(cx).focused_workspace();
        // O rascunho é de um workspace: não vaza para outro.
        if ws != self.commit_ws {
            self.clear_commit_fields(window, cx);
        }
        self.commit_ws = ws;
        self.commit_open = true;
        self.commit_message
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn close_commit_form(&mut self, cx: &mut Context<Self>) {
        if let Some(ws) = &self.commit_ws {
            self.store.update(cx, |s, _| s.cancel_commit_message(ws));
        }
        // Mantém `commit_ws` para o rascunho voltar ao reabrir.
        self.commit_open = false;
        cx.notify();
    }

    pub(crate) fn submit_commit(&mut self, cx: &mut Context<Self>) {
        let message = self.commit_message.read(cx).value().to_string();
        let new_branch = Some(self.commit_branch.read(cx).value().trim().to_string())
            .filter(|name| !name.is_empty());
        self.store.update(cx, |s, cx| {
            s.git_action(flux_protocol::GitAction::Commit {
                message,
                new_branch,
            });
            cx.notify();
        });
    }

    /// Leva aos campos o que chegou do daemon e do agente.
    fn sync_commit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws) = self.commit_ws.clone() else {
            return;
        };
        let (committed, message) = self.store.update(cx, |s, _| {
            (s.take_committed(&ws), s.take_commit_message(&ws))
        });
        if let Some(message) = message {
            self.commit_message
                .update(cx, |input, cx| input.set_value(message, window, cx));
        }
        let suggestion = self
            .store
            .read(cx)
            .git_panel()
            .and_then(|p| p.flow.as_ref()?.missing_identity.clone());
        if let Some(identity) = suggestion
            && self.commit_open
            && !std::mem::replace(&mut self.identity_prefilled, true)
        {
            self.identity_name
                .update(cx, |input, cx| input.set_value(identity.name, window, cx));
            self.identity_email
                .update(cx, |input, cx| input.set_value(identity.email, window, cx));
        }
        if committed {
            self.commit_open = false;
            self.clear_commit_fields(window, cx);
        }
    }

    fn clear_commit_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_message
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.commit_branch
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    /// Campo de mensagem e rolagem de cada conversa visível.
    fn sync_composers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_github(window, cx);
        let restored = self.store.update(cx, |s, _| s.restore_prompt.take());
        if let Some((thread, text, attachments)) = restored
            && let Some(composer) = self.composers.get(&thread)
        {
            if !attachments.is_empty() {
                self.draft_attachments.insert(thread.clone(), attachments);
            }
            composer.input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        }
        let store = self.store.read(cx);
        let mut wanted = store.visible();
        if self.assistant_open
            && let Some(tid) = self.page_thread(store)
        {
            wanted.push(tid);
        }
        wanted.extend(self.agent_window.clone());
        let ids: Vec<String> = wanted
            .into_iter()
            .filter(|id| store.chats.contains_key(id) && !self.composers.contains_key(id))
            .collect();
        for id in ids {
            let input = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder(tr!("Peça algo ao agente", "Ask the agent something"))
                    .soft_wrap(true)
                    .auto_grow(1, 4)
                    .submit_on_enter(true)
            });
            let thread = id.clone();
            let sent = cx.subscribe_in(
                &input,
                window,
                move |this, _, event, window, cx| match event {
                    InputEvent::Change => {
                        this.sync_composer_chips(&thread, cx);
                        this.mention_idx = 0;
                        this.mention_dismissed = None;
                        let is_open = this.mention_state(&thread, cx).is_some();
                        if is_open && !this.mention_was_open {
                            this.mention_anim += 1;
                        }
                        this.mention_was_open = is_open;
                        cx.notify();
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        if *shift {
                            return;
                        }
                        if !this.try_accept_mention(&thread, window, cx) {
                            this.send(&thread, window, cx);
                        }
                    }
                    _ => {}
                },
            );
            input.update(cx, |input, cx| input.focus(window, cx));
            self.composers.insert(id, Composer::new(input, sent));
        }
        let store = self.store.read(cx);
        let mut shown = store.visible();
        if self.assistant_open {
            shown.extend(self.page_thread(store));
        }
        shown.extend(self.agent_window.clone());
        for id in shown.iter().filter(|id| !self.shown_chats.contains(id)) {
            if let Some(composer) = self.composers.get_mut(id) {
                composer.jump_to_bottom();
            }
        }
        self.shown_chats = shown;
        for (id, composer) in &mut self.composers {
            if let Some(chat) = self.store.read(cx).chats.get(id) {
                composer.follow(chat.version);
            }
        }
    }

    fn sync_question_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending: Vec<(String, flux_protocol::QuestionRequest)> = self
            .store
            .read(cx)
            .pending_questions
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        self.question_drafts.retain(|tid, draft| {
            pending
                .iter()
                .any(|(k, req)| k == tid && req.request_id == draft.state.request_id)
        });
        for (tid, req) in pending {
            if self.question_drafts.contains_key(&tid) {
                continue;
            }
            let state = QuestionState::new(&req);
            let mut custom_inputs = Vec::with_capacity(req.questions.len());
            let mut subs = Vec::with_capacity(req.questions.len());
            for _ in &req.questions {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(tr!("Digite sua resposta…", "Type your answer…"))
                });
                let thread_for_enter = tid.clone();
                let sub = cx.subscribe_in(
                    &input,
                    window,
                    move |this, _, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::PressEnter { .. }) {
                            if let Some(req) = this
                                .store
                                .read(cx)
                                .pending_questions
                                .get(&thread_for_enter)
                                .cloned()
                                && let Some(draft) = this.question_drafts.get_mut(&thread_for_enter)
                                && let Some(q) = req.questions.get(draft.state.step)
                            {
                                draft.state.ensure_other_selected(q);
                            }
                            this.question_advance_or_submit(&thread_for_enter, window, cx);
                        }
                    },
                );
                custom_inputs.push(input);
                subs.push(sub);
            }
            self.question_drafts.insert(
                tid,
                QuestionDraft {
                    state,
                    custom_inputs,
                    _subs: subs,
                },
            );
        }
    }

    fn sync_credential_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending: Vec<flux_protocol::CredentialRequest> = self
            .store
            .read(cx)
            .pending_credentials
            .values()
            .flatten()
            .cloned()
            .collect();
        self.credential_drafts.retain(|rid, draft| {
            let keep = pending.iter().any(|req| req.request_id == *rid);
            if !keep {
                draft.clear_inputs(window, cx);
            }
            keep
        });
        for req in pending {
            if self.credential_drafts.contains_key(&req.request_id) {
                continue;
            }
            let mut inputs = HashMap::with_capacity(req.fields.len());
            for field in &req.fields {
                let secret = field.secret;
                let placeholder = if field.label.trim().is_empty() {
                    field.name.clone()
                } else {
                    field.label.clone()
                };
                let input = cx.new(|cx| {
                    let st = InputState::new(window, cx).placeholder(placeholder);
                    if secret { st.masked(true) } else { st }
                });
                inputs.insert(field.name.clone(), input);
            }
            self.credential_drafts
                .insert(req.request_id.clone(), CredentialDraft { inputs });
        }
    }

    pub(crate) fn submit_credential(
        &mut self,
        thread_id: &str,
        request_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.credential_drafts.get(request_id) else {
            return;
        };
        let values = draft.collect_values(cx);
        draft.clear_inputs(window, cx);
        self.store.update(cx, |s, cx| {
            s.submit_credential(thread_id, request_id, values, cx)
        });
    }

    pub(crate) fn cancel_credential(
        &mut self,
        thread_id: &str,
        request_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(draft) = self.credential_drafts.remove(request_id) {
            draft.clear_inputs(window, cx);
        }
        self.store
            .update(cx, |s, cx| s.cancel_credential(thread_id, request_id, cx));
    }

    pub(crate) fn select_question_option(
        &mut self,
        thread_id: &str,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(req) = self
            .store
            .read(cx)
            .pending_questions
            .get(thread_id)
            .cloned()
        else {
            return;
        };
        let Some(draft) = self.question_drafts.get_mut(thread_id) else {
            return;
        };
        let Some(q) = req.questions.get(draft.state.step) else {
            return;
        };
        let other_idx = QuestionState::other_index(q);
        draft.state.toggle_option(q, idx);
        if idx == other_idx
            && draft.state.is_selected(draft.state.step, other_idx)
            && let Some(input) = draft.custom_inputs.get(draft.state.step)
        {
            input.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn question_go_back(
        &mut self,
        thread_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(draft) = self.question_drafts.get_mut(thread_id)
            && draft.state.go_back()
        {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn question_advance_or_submit(
        &mut self,
        thread_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(req) = self
            .store
            .read(cx)
            .pending_questions
            .get(thread_id)
            .cloned()
        else {
            return;
        };
        let done = self
            .question_drafts
            .get_mut(thread_id)
            .is_some_and(|draft| draft.state.advance(req.questions.len()));
        if done {
            let Some(draft) = self.question_drafts.remove(thread_id) else {
                return;
            };
            let custom = draft.custom_texts(cx);
            let resp = draft.state.build_response(&req, &custom);
            self.store
                .update(cx, |s, cx| s.answer_question(thread_id, resp, cx));
            if let Some(composer) = self.composers.get(thread_id) {
                composer.input.update(cx, |i, cx| i.focus(window, cx));
            }
        } else {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn cancel_question(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        let Some(req) = self
            .store
            .read(cx)
            .pending_questions
            .get(thread_id)
            .cloned()
        else {
            return;
        };
        self.question_drafts.remove(thread_id);
        let resp = QuestionResponse {
            request_id: req.request_id,
            cancelled: true,
            answers: Vec::new(),
        };
        self.store
            .update(cx, |s, cx| s.answer_question(thread_id, resp, cx));
    }

    fn sync_composer_chips(&self, thread_id: &str, cx: &mut Context<Self>) {
        let Some(composer) = self.composers.get(thread_id) else {
            return;
        };
        let store = self.store.read(cx);
        let agent = store
            .chats
            .get(thread_id)
            .map_or(&[][..], |c| c.commands.as_slice());
        let known = Known::new(
            &store.providers,
            agent,
            &store.skills,
            &store.plugins,
            &store.projects,
        );
        let input = composer.input.clone();
        sync_chips(&input, &known, cx);
    }

    fn mention_state(&self, thread_id: &str, cx: &App) -> Option<(usize, Vec<MentionItem>)> {
        if self
            .open_config
            .as_ref()
            .is_some_and(|(id, _)| id == thread_id)
        {
            return None;
        }
        let composer = self.composers.get(thread_id)?;
        let current = composer.input.read(cx).value().to_string();
        if self.mention_dismissed.as_deref() == Some(current.as_str()) {
            return None;
        }
        let (start, query) = composer_mention(composer.input.read(cx))?;
        let store = self.store.read(cx);
        let agent_cmds = store
            .chats
            .get(thread_id)
            .map(|c| c.commands.as_slice())
            .unwrap_or(&[]);
        let sigil = current.as_bytes().get(start).copied();
        let items = if sigil == Some(b'$') {
            plugin_mention_candidates(&query, &store.plugins, &store.official)
        } else if sigil == Some(b'#') {
            project_mention_candidates(&query, &store.projects)
        } else {
            mention_items_for(
                sigil,
                &query,
                &store.providers,
                &store.model_cache,
                agent_cmds,
                &store.skills,
            )
        };
        (!items.is_empty() || matches!(sigil, Some(b'$' | b'#'))).then_some((start, items))
    }

    pub(crate) fn has_modal_overlay(&self) -> bool {
        self.settings_open || self.has_modal_overlay_except_settings()
    }

    pub(crate) fn has_modal_overlay_except_settings(&self) -> bool {
        self.palette_open
            || self.diff_modal_open
            || self.usage_open
            || self.confirm.is_some()
            || self.close_modal_open
            || self.worktree_modal.is_some()
            || self.preview_attachment.is_some()
            || self.agent_window.is_some()
            || self.bot_work_panel.is_some()
            || self.memory_open
            || self.vault_open
            || self.github_ui.confirm.is_some()
    }

    pub(crate) fn is_anim_window_active(&self, window: &Window) -> bool {
        #[cfg(test)]
        if let Some(forced) = self.force_window_active {
            return forced;
        }
        window.is_window_active()
    }

    fn is_anim_window_active_cached(&self) -> bool {
        #[cfg(test)]
        if let Some(forced) = self.force_window_active {
            return forced;
        }
        self.window_active
    }

    fn login_terminal_active(&self, cx: &App) -> bool {
        let visible = match &self.onboarding {
            Some(onboarding) => onboarding.step == 1,
            None => {
                self.settings_open
                    && matches!(
                        self.settings_section,
                        SettingsSection::Providers | SettingsSection::Flux
                    )
            }
        };
        visible && self.store.read(cx).login_terminal.is_some()
    }

    /// Campos cujas teclas não podem chegar ao PTY nem a `pending_questions`.
    fn text_input_focused(&self, window: &Window, cx: &App) -> bool {
        let focused =
            |input: &Entity<InputState>| input.read(cx).focus_handle(cx).is_focused(window);
        self.bot_work_input_focused(window, cx)
            || focused(&self.model_search)
            || focused(&self.bots_task)
            || focused(&self.bot_name)
            || focused(&self.bot_role)
            || self
                .bot_instructions
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self.bot_memory.read(cx).focus_handle(cx).is_focused(window)
            || focused(&self.rename_tab_input)
            || focused(&self.commit_branch)
            || focused(&self.line_note_input)
            || focused(&self.identity_name)
            || focused(&self.identity_email)
            || self
                .commit_message
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || (self.settings_open
                && (focused(&self.account_input)
                    || focused(&self.github_input)
                    || focused(&self.flux_form.key)
                    || focused(&self.flux_form.url)
                    || focused(&self.flux_form.filter)))
    }

    fn terminal_key_context_active(&self, window: &Window, cx: &App) -> bool {
        if self.has_modal_overlay_except_settings()
            || self.reduced_motion_focus.is_focused(window)
            || self.editor_input_focused(window, cx)
            || self.text_input_focused(window, cx)
        {
            return false;
        }
        if self.settings_open || self.onboarding.is_some() {
            // Permite que Tab/Shift-Tab/Escape cheguem ao PTY do login terminal somente em Provedores.
            return self.login_terminal_active(cx);
        }
        let on_top = self.right_panel_visible_on_top(cx);
        let mode = self.current_right_panel_mode(cx);
        let rp_picker_focused = on_top
            && mode == RightPanelMode::Picker
            && self.right_panel_focus.is_picker_focused(window);
        let rp_unavail_focused = on_top
            && mode == RightPanelMode::Browser
            && !self.store.read(cx).browser_live()
            && self.right_panel_focus.is_browser_unavail_focused(window);
        let browser_url_focused = on_top
            && mode == RightPanelMode::Browser
            && self
                .browser_url
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
        let browser_page_focused = on_top
            && mode == RightPanelMode::Browser
            && self.store.read(cx).browser_live()
            && self.browser_focus.is_focused(window);
        let sidebar_term_focused = on_top
            && mode == RightPanelMode::Terminal
            && self.sidebar_terminal_focus.is_focused(window);
        if rp_picker_focused || rp_unavail_focused || browser_url_focused {
            return false;
        }
        if browser_page_focused || sidebar_term_focused {
            return true;
        }
        if self.assistant_open {
            return false;
        }
        // Só aplica `TERMINAL_CONTEXT` quando a aba ativa do palco é de fato um terminal.
        let store = self.store.read(cx);
        store
            .focused
            .as_deref()
            .is_some_and(|id| store.screens.contains_key(id))
    }

    fn sync_continuous_animations(&mut self, window: &Window, cx: &mut Context<Self>) {
        let reduced = self.reduced_motion || cx.reduce_motion();
        let active = self.is_anim_window_active(window);
        self.window_active = active;
        let base_anim = motion::should_animate_continuous(
            reduced,
            active,
            self.window_visible,
            self.has_modal_overlay(),
            true,
        );
        let theme = self.theme;
        let assistant_mounted = self.assistant_open && !self.settings_open;
        let assistant_anim = base_anim && assistant_mounted;
        let mood = self.current_assistant_mood(cx);
        self.assistant_mascot.update(cx, |m, cx| {
            m.sync(mood, 32.0, assistant_anim, theme, cx);
        });

        if !assistant_anim {
            self.pause_pets(cx);
        }

        let any_active = assistant_anim;
        if any_active {
            if self.continuous_anim_task.is_none() {
                self.continuous_anim_task = Some(cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(motion::CONTINUOUS_ANIM_MS))
                            .await;
                        let keep = this
                            .update(cx, |shell, cx| {
                                let elapsed = shell.continuous_anim_start.elapsed().as_secs_f32();
                                let mut ticked = false;
                                let reduced = shell.reduced_motion || cx.reduce_motion();
                                if reduced
                                    || !shell.is_anim_window_active_cached()
                                    || !shell.window_visible
                                    || shell.has_modal_overlay()
                                {
                                    shell.assistant_mascot.update(cx, |m, cx| m.pause(cx));
                                    shell.pause_pets(cx);
                                    shell.continuous_anim_task = None;
                                    return false;
                                }
                                if shell.assistant_open && !shell.settings_open {
                                    shell.assistant_mascot.update(cx, |m, cx| {
                                        m.tick(elapsed, cx);
                                    });
                                    for pet in shell.pets.borrow().values() {
                                        pet.update(cx, |pet, cx| pet.tick(elapsed, cx));
                                    }
                                    ticked = true;
                                }
                                if ticked {
                                    shell.continuous_anim_ticks =
                                        shell.continuous_anim_ticks.wrapping_add(1);
                                } else {
                                    // Nunca deixar handle zumbi `Some` quando nenhuma view está montada.
                                    shell.assistant_mascot.update(cx, |m, cx| m.pause(cx));
                                    shell.continuous_anim_task = None;
                                }
                                ticked
                            })
                            .unwrap_or(false);
                        if !keep {
                            break;
                        }
                    }
                }));
            }
        } else {
            self.continuous_anim_task = None;
        }
    }

    fn pause_pets(&self, cx: &mut Context<Self>) {
        for pet in self.pets.borrow().values() {
            pet.update(cx, |pet, cx| pet.pause(cx));
        }
    }

    pub(crate) fn set_reduced_motion(&mut self, reduced: bool, cx: &mut Context<Self>) {
        self.reduced_motion = reduced;
        cx.set_reduce_motion(reduced);
        if reduced {
            self.continuous_anim_task = None;
            self.assistant_mascot.update(cx, |m, cx| m.pause(cx));
        }
        self.prefs.reduced_motion = Some(reduced);
        self.prefs.save();
        cx.notify();
    }

    fn current_assistant_mood(&self, cx: &App) -> MascotMood {
        let store = self.store.read(cx);
        let tid = store
            .assistant_thread_id
            .as_deref()
            .filter(|id| store.threads.iter().any(|t| t.id == *id));
        let thread = tid.and_then(|id| store.threads.iter().find(|t| t.id == id));
        let subs = tid
            .map(|id| store.visible_subagents(id))
            .unwrap_or_default();
        let has_error = store.error.is_some()
            || thread.is_some_and(|t| t.state == AgentState::Error)
            || subs
                .iter()
                .any(|s| s.status == flux_protocol::SubagentStatus::Failed);
        let working_sub = subs
            .iter()
            .any(|s| s.status == flux_protocol::SubagentStatus::Working);
        let thread_working = working_sub || thread.is_some_and(|t| t.state == AgentState::Working);
        // Streaming real apenas quando o último turno está em execução (`running == true`)
        // e o ÚLTIMO item desse turno é texto não vazio.
        let streaming_text_active = thread.is_some_and(|t| t.state == AgentState::Working)
            && tid
                .and_then(|id| store.chats.get(id))
                .and_then(|c| c.turns.last())
                .filter(|turn| turn.running)
                .and_then(|turn| turn.items.last())
                .is_some_and(
                    |it| matches!(it, crate::state::Item::Text(t) if !t.trim().is_empty()),
                );
        let has_attention = !store.pending_questions.is_empty()
            || store
                .pending_vault_approvals
                .values()
                .any(|v| !v.is_empty())
            || store.pending_credentials.values().any(|v| !v.is_empty())
            || store.pending_worktrees.values().any(|v| !v.is_empty())
            || store
                .file_drafts
                .values()
                .any(|d| d.status == crate::state::DraftStatus::Conflict)
            || thread.is_some_and(|t| {
                matches!(
                    t.state,
                    AgentState::WaitingApproval | AgentState::WaitingInput
                )
            })
            || store.chats.values().any(|c| {
                c.turns.iter().any(|turn| {
                    turn.items.iter().any(|it| {
                        matches!(it, crate::state::Item::Permission { allowed: None, .. })
                    })
                })
            });
        let has_cancelled_sub = subs
            .iter()
            .any(|s| s.status == flux_protocol::SubagentStatus::Cancelled);
        let has_completed_run = !has_cancelled_sub
            && ((!subs.is_empty()
                && subs
                    .iter()
                    .all(|s| s.status == flux_protocol::SubagentStatus::Completed))
                || thread.is_some_and(|t| t.state == AgentState::Done));
        derive_assistant_mood(
            has_error,
            has_attention,
            thread_working,
            streaming_text_active,
            has_completed_run,
        )
    }

    pub(crate) fn open_linked_thread(
        &mut self,
        thread_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (exists, is_assistant, subagent) = {
            let s = self.store.read(cx);
            (
                s.threads.iter().any(|t| t.id == thread_id),
                s.assistant_thread_id.as_deref() == Some(thread_id),
                s.subagents
                    .values()
                    .flatten()
                    .find(|a| a.child_thread_id == thread_id)
                    .map(|a| a.task_id.clone()),
            )
        };
        // Conversa de subagente ainda não listada: o daemon a entrega antes de abrir.
        if !exists && subagent.is_none() {
            return;
        }
        self.memory_open = false;
        self.vault_open = false;
        self.vault_form.clear_secret(window, cx);
        let is_bot = self
            .store
            .read(cx)
            .bot_threads
            .iter()
            .any(|bot| bot.id == thread_id);
        if is_assistant || is_bot {
            self.close_settings(cx);
            self.assistant_open = true;
            self.open_bot_chat(is_bot.then(|| thread_id.to_owned()), cx);
        } else {
            self.close_settings(cx);
            self.assistant_open = false;
            self.store.update(cx, |s, cx| match subagent {
                Some(task_id) if !exists => s.open_subagent(&task_id),
                _ => s.open_followup_history(thread_id, cx),
            });
        }
        cx.notify();
    }

    pub(crate) fn apply_mention_choice(
        &mut self,
        thread_id: &str,
        start: usize,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(composer) = self.composers.get(thread_id) else {
            return;
        };
        let current = composer.input.read(cx).value().to_string();
        let cursor = composer.input.read(cx).cursor();
        let (next, end) = apply_mention(&current, start, cursor, name);
        let end = end_position(&next[..end]);
        composer.input.update(cx, |input, cx| {
            input.set_value(next, window, cx);
            input.set_cursor_position(end, window, cx);
        });
        self.sync_composer_chips(thread_id, cx);
        self.mention_idx = 0;
        self.mention_dismissed = None;
        self.mention_was_open = false;
        cx.notify();
    }

    fn try_accept_mention(
        &mut self,
        thread_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((start, items)) = self.mention_state(thread_id, cx) else {
            return false;
        };
        if items.is_empty() {
            return false;
        }
        let idx = self.mention_idx.min(items.len() - 1);
        let insert = items[idx].insert.clone();
        self.apply_mention_choice(thread_id, start, &insert, window, cx);
        true
    }

    pub(crate) fn jump_chat_to_bottom(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(composer) = self.composers.get_mut(id) {
            composer.jump_to_bottom();
            cx.notify();
        }
    }

    /// Abre o botão de parar quando o agente pega a tela e o fecha quando devolve.
    fn sync_computer(&mut self, cx: &mut Context<Self>) {
        let busy = self.store.read(cx).computer.control.is_some();
        if !busy {
            self.computer_float = None;
            return;
        }
        if self.computer_float.is_some() || cfg!(test) {
            return;
        }
        match crate::computer_float::Float::open() {
            Ok((float, clicked)) => {
                self.computer_float = Some(float);
                cx.spawn(async move |this, cx| {
                    if clicked.await.is_ok() {
                        let _ = this.update(cx, |this, cx| this.stop_computer(cx));
                    }
                })
                .detach();
            }
            Err(error) => eprintln!("botão de parar indisponível: {error:#}"),
        }
    }

    pub(crate) fn stop_computer(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.computer_stop();
            cx.notify();
        });
    }

    pub(crate) fn send(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.composers.get_mut(id) else {
            return;
        };
        let text = composer.input.read(cx).value();
        // Comando do próprio Flux: não vai para o agente.
        if text.trim() == "@reload" {
            composer
                .input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.store.update(cx, |s, cx| {
                s.reload();
                cx.notify();
            });
            self.sync_composer_chips(id, cx);
            cx.notify();
            return;
        }
        let has_attachments = self
            .draft_attachments
            .get(id)
            .is_some_and(|list| !list.is_empty());
        // Gravando: o texto falado entra antes de enviar.
        if self.send_after_dictation(id, window, cx) {
            return;
        }
        let Some(composer) = self.composers.get_mut(id) else {
            return;
        };
        if text.trim().is_empty() && !has_attachments {
            return;
        }
        let attachments = self.draft_attachments.remove(id).unwrap_or_default();
        let busy = self.store.read(cx).threads.iter().any(|t| {
            t.id == id && matches!(t.state, AgentState::Working | AgentState::WaitingApproval)
        });
        if !busy {
            let prev_len = self
                .store
                .read(cx)
                .chats
                .get(id)
                .map_or(0, |c| c.turns.len());
            self.last_sent_turn = Some((id.to_owned(), prev_len));
        }
        composer.jump_to_bottom();
        composer
            .input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.store.update(cx, |store, cx| {
            store.prompt(id, &text, &attachments);
            cx.notify();
        });
    }

    fn insert_image_token(
        &mut self,
        thread_id: &str,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_in_composer(thread_id, &format!("[{label}] "), window, cx);
    }

    /// Insere no cursor do composer, separando da palavra anterior.
    fn insert_in_composer(
        &mut self,
        thread_id: &str,
        snippet: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(composer) = self.composers.get(thread_id) else {
            return;
        };
        let input = composer.input.clone();
        input.update(cx, |input, cx| {
            let text = input.value().to_string();
            let cursor = input.cursor().min(text.len());
            let mut next = String::with_capacity(text.len() + snippet.len() + 1);
            let before = &text[..cursor];
            next.push_str(before);
            if !before.is_empty() && !before.ends_with(char::is_whitespace) {
                next.push(' ');
            }
            next.push_str(snippet);
            let new_cursor = next.len();
            next.push_str(&text[cursor..]);
            input.set_value(next.clone(), window, cx);
            let pos = end_position(&next[..new_cursor]);
            input.set_cursor_position(pos, window, cx);
        });
        self.sync_composer_chips(thread_id, cx);
    }

    pub(crate) fn attach_paths(
        &mut self,
        thread_id: &str,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut added_images: Vec<String> = Vec::new();
        let mut first_error: Option<String> = None;
        for path in paths {
            let res = {
                let list = self
                    .draft_attachments
                    .entry(thread_id.to_owned())
                    .or_default();
                match attachments::from_file_path(path, list) {
                    Ok(att) => {
                        let img_label = (att.kind == "image").then(|| att.label.clone());
                        list.push(att);
                        Ok(img_label)
                    }
                    Err(err) => Err(err),
                }
            };
            match res {
                Ok(Some(label)) => added_images.push(label),
                Ok(None) => {}
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
        for label in added_images {
            self.insert_image_token(thread_id, &label, window, cx);
        }
        if let Some(err) = first_error {
            self.store.update(cx, |s, _| s.error = Some(err));
        }
        cx.notify();
    }

    pub(crate) fn prompt_attach_files(
        &mut self,
        thread_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr!("Anexar imagens ou arquivos", "Attach images or files").into()),
        });
        let tid = thread_id.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && !paths.is_empty()
            {
                let _ = this.update_in(cx, |shell, window, cx| {
                    shell.attach_paths(&tid, &paths, window, cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn remove_attachment(
        &mut self,
        thread_id: &str,
        att_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removed_label = self.draft_attachments.get_mut(thread_id).and_then(|list| {
            let idx = list.iter().position(|a| a.id == att_id)?;
            let att = list.remove(idx);
            (att.kind == "image").then_some(att.label)
        });
        if let Some(label) = removed_label
            && let Some(composer) = self.composers.get(thread_id)
        {
            let input = composer.input.clone();
            let token = format!("[{label}]");
            let token_sp = format!("[{label}] ");
            input.update(cx, |input, cx| {
                let text = input.value().to_string();
                let cleaned = text.replace(&token_sp, "").replace(&token, "");
                if cleaned != text {
                    input.set_value(cleaned, window, cx);
                }
            });
            self.sync_composer_chips(thread_id, cx);
        }
        cx.notify();
    }

    fn on_paste_action(
        &mut self,
        _: &gpui_kit::component::input::Paste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.close_modal_open {
            cx.stop_propagation();
            return;
        }
        if self.editor_input_focused(window, cx) {
            return;
        }
        if self.memory_open
            && (self
                .memory_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
                || self
                    .memory_edit_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window))
        {
            return;
        }
        if self.vault_open && self.vault_form.is_any_focused(window, cx) {
            return;
        }
        let target_thread = self.chat_target(cx);
        let Some(thread_id) = target_thread else {
            return;
        };
        if !self.composers.contains_key(&thread_id) {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let mut images = Vec::new();
        for entry in item.entries() {
            if let ClipboardEntry::Image(img) = entry {
                images.push(img.clone());
            }
        }
        if images.is_empty() {
            // Clipboard sem imagem: deixa o Paste padrão de texto seguir normalmente.
            return;
        }
        let mut added_labels = Vec::new();
        let mut first_error = None;
        for image in images {
            let existing_len = self.draft_attachments.get(&thread_id).map_or(0, Vec::len);
            if existing_len >= flux_protocol::MAX_CHAT_ATTACHMENTS {
                first_error = Some(trf!(
                    "Limite de {} anexos por mensagem atingido.",
                    "Limit of {} attachments per message reached.",
                    flux_protocol::MAX_CHAT_ATTACHMENTS
                ));
                break;
            }
            let num = self
                .draft_attachments
                .get(&thread_id)
                .map_or(1, |list| attachments::next_image_number(list));
            let label = format!("Imagem {num}");
            let ext = image.format.extension();
            let mime = image.format.mime_type();
            match attachments::save_clipboard_image(
                &thread_id,
                &image.bytes,
                ext,
                mime,
                label.clone(),
            ) {
                Ok(att) => {
                    self.draft_attachments
                        .entry(thread_id.clone())
                        .or_default()
                        .push(att);
                    added_labels.push(label);
                }
                Err(err) => {
                    first_error = Some(err);
                    break;
                }
            }
        }
        for label in added_labels {
            self.insert_image_token(&thread_id, &label, window, cx);
        }
        if let Some(err) = first_error {
            self.store.update(cx, |s, _| s.error = Some(err));
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Fecha um terminal, ou abre o modal próprio de confirmação para excluir uma conversa.
    fn close_tab(&mut self, id: String, _window: &mut Window, cx: &mut Context<Self>) {
        if self.store.read(cx).plugin_blocks.iter().any(|b| b.id == id) {
            return self.store.update(cx, |s, cx| s.close_plugin_block(&id, cx));
        }
        if !self.store.read(cx).threads.iter().any(|t| t.id == id) {
            return self.store.update(cx, |s, cx| s.close_terminal(&id, cx));
        }
        self.confirm_anim += 1;
        self.confirm = Some(ConfirmModal {
            title: tr!("Excluir conversa?", "Delete chat?"),
            detail: tr!(
                "O histórico e os checkpoints desta conversa serão apagados. Os arquivos do projeto não mudam.",
                "This chat's history and checkpoints will be deleted. Project files are unchanged."
            ),
            confirm_label: tr!("Excluir", "Delete"),
            destructive: true,
            action: ConfirmAction::DeleteThread(id),
        });
        cx.notify();
    }

    /// Sem animação de saída: movimento reduzido, e os testes, que não esperam o relógio.
    fn exit_still(&self, cx: &App) -> bool {
        cfg!(test) || self.reduced_motion || cx.reduce_motion()
    }

    fn fade(&self, element: AnyElement, opacity: f32) -> AnyElement {
        if opacity < 1. {
            self.moving.set(true);
        }
        exit::fading(element, opacity)
    }

    /// Abre ou fecha a lista de ações; ao fechar, espera a animação antes de desmontar.
    pub(crate) fn toggle_activity(&mut self, key: &str, cx: &mut Context<Self>) {
        self.toggle_reveal(|shell| &mut shell.open_activities, key, cx);
    }

    pub(crate) fn toggle_thought(&mut self, key: &str, cx: &mut Context<Self>) {
        self.toggle_reveal(|shell| &mut shell.open_thoughts, key, cx);
    }

    fn toggle_reveal(
        &mut self,
        set: fn(&mut Self) -> &mut HashSet<String>,
        key: &str,
        cx: &mut Context<Self>,
    ) {
        let closing = format!("{key}:closing");
        if !set(self).contains(key) {
            set(self).insert(key.to_owned());
        } else if !set(self).remove(&closing) {
            set(self).insert(closing.clone());
            let key = key.to_owned();
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(motion::CLOSE_MS))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    // Reaberta no meio do caminho: não desmonta.
                    if set(this).remove(&closing) {
                        set(this).remove(&key);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(crate) fn open_agent_window(
        &mut self,
        thread_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.agent_window = Some(thread_id.to_owned());
        self.agent_window_closing = false;
        self.agent_window_anim += 1;
        self.store.update(cx, |s, _| s.load_side_chat(thread_id));
        if let Some(composer) = self.composers.get(thread_id) {
            composer.input.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }

    /// Fecha com animação; desmonta quando ela termina.
    pub(crate) fn close_agent_window(&mut self, cx: &mut Context<Self>) {
        if self.agent_window.is_none() || self.agent_window_closing {
            return;
        }
        self.agent_window_closing = true;
        let gen_id = self.agent_window_anim;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::CLOSE_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                // Outra janela aberta nesse meio tempo não é desmontada.
                if this.agent_window_anim == gen_id && this.agent_window_closing {
                    this.agent_window = None;
                    this.agent_window_closing = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.palette_open || self.palette_closing {
            self.vault_open = false;
            self.vault_form.clear_secret(window, cx);
            self.palette_open = true;
            self.palette_closing = false;
            self.palette_close_gen = self.palette_close_gen.wrapping_add(1);
            self.palette_anim = self.palette_anim.wrapping_add(1);
            self.palette_idx = 0;
            self.palette_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
            self.store.update(cx, |s, _| s.ensure_files());
            cx.notify();
        } else {
            self.close_palette(cx);
        }
    }

    fn execute_selected_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.palette_input.read(cx).value().to_string();
        let items = build_palette_items(self.store.read(cx), &query);
        if let Some(item) = items.get(self.palette_idx).or_else(|| items.first()) {
            self.run_palette_action(item.action.clone(), window, cx);
        }
    }

    pub(crate) fn run_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_palette(cx);
        match action {
            PaletteAction::NewChat => {
                self.close_settings(cx);
                self.store.update(cx, |s, _| s.new_default_thread());
            }
            PaletteAction::NewTerminal => {
                self.close_settings(cx);
                self.store.update(cx, |s, _| s.new_terminal());
            }
            PaletteAction::ToggleSplit => {
                self.close_settings(cx);
                self.store.update(cx, |s, cx| s.toggle_split(cx));
            }
            PaletteAction::ToggleReview => {
                // `toggle_review` fecha Configurações via `close_settings` (limpando `login_terminal`).
                self.toggle_review(cx);
            }
            PaletteAction::ToggleSidebar => {
                self.collapsed = !self.collapsed;
                self.sidebar_anim += 1;
                self.sidebar_animate = true;
                self.persist_prefs(cx);
            }
            PaletteAction::OpenSettings => {
                if self.settings_open {
                    self.close_settings(cx);
                } else {
                    self.open_settings(cx);
                }
            }
            PaletteAction::OpenUsage => {
                if self.usage_open && !self.usage_closing {
                    self.close_usage(cx);
                } else {
                    self.open_usage(cx);
                }
            }
            PaletteAction::ToggleTheme => self.toggle_theme(window, cx),
            PaletteAction::NewWorktree(project_id) => {
                self.open_worktree_modal(project_id, window, cx);
            }
            PaletteAction::AddProject => self.add_project(cx),
            PaletteAction::SelectWorkspace(id) => {
                self.close_settings(cx);
                let review_open = self.review_open;
                self.store.update(cx, |s, cx| {
                    s.select_workspace(Some(id), cx);
                    if review_open {
                        s.refresh_review();
                    }
                });
            }
            PaletteAction::SelectTab(id) => {
                self.close_settings(cx);
                self.store.update(cx, |s, cx| s.select_tab(&id, cx));
            }
            PaletteAction::OpenFile(path) => {
                self.close_settings(cx);
                self.right_panel_picker_for = None;
                self.browser_temp_for = None;
                if let Some(pid) = self.store.read(cx).focused_project() {
                    self.right_panel_modes
                        .insert(pid, RightPanelMode::Files.as_str().into());
                } else {
                    self.fallback_right_mode = RightPanelMode::Files;
                }
                let place = self.review_place.dock_place();
                self.store.update(cx, |s, _| s.dock_active.remove(&place));
                self.sync_panel_project(cx);
                if !self.review_open || self.review_closing {
                    self.open_review(cx);
                } else {
                    self.persist_prefs(cx);
                }
                self.store.update(cx, |s, _| s.open_file(path));
            }
            PaletteAction::OpenPluginBlock {
                plugin_id,
                block_id,
            } => {
                self.close_settings(cx);
                self.store
                    .update(cx, |s, _| s.open_plugin_block(&plugin_id, &block_id));
            }
            PaletteAction::ExecPluginCommand {
                plugin_id,
                command_id,
            } => {
                self.store
                    .update(cx, |s, _| s.plugin_command_exec(&plugin_id, &command_id));
            }
        }
        cx.notify();
    }

    pub(crate) fn open_worktree_modal(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let setup = self.prefs.worktree_setup.get(&project_id).cloned();
        self.worktree_setup_input.update(cx, |input, cx| {
            input.set_value(setup.unwrap_or_default(), window, cx)
        });
        self.worktree_modal = Some(project_id);
        self.worktree_anim += 1;
        self.worktree_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn submit_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project_id) = self.worktree_modal.clone() else {
            return;
        };
        let name = self.worktree_input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        self.worktree_modal = None;
        self.worktree_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        let setup = self.worktree_setup_input.read(cx).value().trim().to_owned();
        if setup.is_empty() {
            self.prefs.worktree_setup.remove(&project_id);
        } else {
            self.prefs
                .worktree_setup
                .insert(project_id.clone(), setup.clone());
        }
        self.prefs.save();
        self.store.update(cx, |s, _| {
            s.pending_setup = (!setup.is_empty()).then_some(setup);
            s.create_worktree(project_id, name)
        });
        cx.notify();
    }

    fn execute_confirm(&mut self, action: ConfirmAction, cx: &mut Context<Self>) {
        self.confirm = None;
        match action {
            ConfirmAction::DeleteThread(id) => {
                self.store.update(cx, |s, cx| s.delete_thread(&id, cx));
                self.forget_bot(&id);
            }
            ConfirmAction::Rewind { thread_id, turn } => {
                self.store.update(cx, |s, _| s.rewind(&thread_id, turn));
            }
            ConfirmAction::Revert { thread_id, turn } => {
                self.store.update(cx, |s, _| s.revert(&thread_id, turn));
            }
            ConfirmAction::RemoveWorkspace(id) => {
                self.store
                    .update(cx, |s, cx| s.remove_workspace(id, true, cx));
            }
            ConfirmAction::RemoveProject(id) => {
                self.store.update(cx, |s, cx| {
                    let credentials = project_credentials(s, &id) > 0;
                    s.remove_project(id, credentials, cx);
                });
            }
            ConfirmAction::Dismiss => {}
            ConfirmAction::RestartDaemonForUiAuth => {
                self.store.update(cx, |s, _| s.restart_daemon_for_ui_auth());
            }
        }
        cx.notify();
    }

    fn add_project(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr!("Adicionar repositório", "Add repository").into()),
        });
        let store = self.store.clone();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                store.update(cx, |store, _| store.add_project(path));
            }
        })
        .detach();
    }

    fn on_mention_key(
        &mut self,
        key: MentionKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key == MentionKey::Dismiss
            && let Some(thread) = self.agent_window.clone()
            && self.mention_state(&thread, cx).is_none()
        {
            self.close_agent_window(cx);
            return true;
        }
        if key == MentionKey::Dismiss && self.preview_attachment.is_some() {
            self.preview_attachment = None;
            cx.notify();
            return true;
        }
        if self.palette_open
            || self.confirm.is_some()
            || self.usage_open
            || self.worktree_modal.is_some()
            || self.close_modal_open
        {
            return false;
        }
        let focused = self.chat_target(cx);
        let Some(focused) = focused else {
            return false;
        };
        let Some((_, items)) = self.mention_state(&focused, cx) else {
            return false;
        };
        if items.is_empty() && key != MentionKey::Dismiss {
            return false;
        }
        match key {
            MentionKey::Down | MentionKey::Up => {
                let step = if key == MentionKey::Down {
                    1
                } else {
                    items.len() - 1
                };
                self.mention_idx = (self.mention_idx + step) % items.len();
                self.mention_scroll
                    .scroll_to_item(mention_child_index(&items, self.mention_idx));
            }
            MentionKey::Accept => {
                self.try_accept_mention(&focused, window, cx);
            }
            MentionKey::Dismiss => {
                if let Some(c) = self.composers.get(&focused) {
                    self.mention_dismissed = Some(c.input.read(cx).value().to_string());
                }
                self.mention_was_open = false;
            }
        }
        cx.notify();
        true
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        if self.close_modal_open {
            if stroke.key == "escape" && !self.store.read(cx).close_pending {
                self.close_modal_open = false;
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if self.onboarding.is_some() && !self.login_terminal_active(cx) {
            cx.stop_propagation();
            return;
        }
        if stroke.key == "escape" && self.github_ui.confirm.take().is_some() {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if stroke.key == "escape" {
            self.tabbar_move_armed = false;
        }
        let any_modal_open = self.palette_open
            || self.usage_open
            || self.confirm.is_some()
            || self.worktree_modal.is_some()
            || self.diff_modal_open
            || self.close_modal_open;
        if (stroke.modifiers.control || stroke.modifiers.platform)
            && !stroke.modifiers.shift
            && !stroke.modifiers.alt
            && !stroke.modifiers.function
            && stroke.key.eq_ignore_ascii_case("s")
            && self.right_panel_visible_on_top(cx)
            && self.current_right_panel_mode(cx) == RightPanelMode::Files
            && !any_modal_open
            && self
                .file_editor
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            if let Some((ws, path)) = self.store.read(cx).active_file_key() {
                let _ = self.store.update(cx, |s, _| s.save_draft(&ws, &path));
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if self.memory_open
            && (self
                .memory_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
                || self
                    .memory_edit_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window))
        {
            if stroke.key == "escape" {
                if self.memory_edit_id.take().is_none() {
                    self.memory_open = false;
                }
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        if self.vault_open && self.vault_form.is_any_focused(window, cx) {
            if stroke.key == "escape" {
                self.vault_form.clear_secret(window, cx);
                self.vault_open = false;
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        if self.vault_open && !any_modal_open && stroke.key == "escape" {
            self.vault_form.clear_secret(window, cx);
            self.vault_open = false;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.memory_open && !any_modal_open && stroke.key == "escape" {
            self.memory_open = false;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.diff_modal_open && stroke.key == "escape" {
            self.close_diff_modal(cx);
            cx.stop_propagation();
            return;
        }
        if self.palette_open && !self.palette_closing {
            match stroke.key.as_str() {
                "escape" => {
                    self.close_palette(cx);
                    cx.stop_propagation();
                    return;
                }
                "down" => {
                    let query = self.palette_input.read(cx).value().to_string();
                    let len = build_palette_items(self.store.read(cx), &query).len();
                    if len > 0 {
                        self.palette_idx = (self.palette_idx + 1) % len;
                        cx.notify();
                    }
                    cx.stop_propagation();
                    return;
                }
                "up" => {
                    let query = self.palette_input.read(cx).value().to_string();
                    let len = build_palette_items(self.store.read(cx), &query).len();
                    if len > 0 {
                        self.palette_idx = (self.palette_idx + len - 1) % len;
                        cx.notify();
                    }
                    cx.stop_propagation();
                    return;
                }
                "enter" => {
                    self.execute_selected_palette(window, cx);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        if self.commit_open
            && self.text_input_focused(window, cx)
            && stroke.key.as_str() == "escape"
        {
            self.close_commit_form(cx);
            self.focus.focus(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.tab_menu.is_some() && stroke.key.as_str() == "escape" {
            self.tab_menu = None;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.renaming_tab.is_some() && stroke.key.as_str() == "escape" {
            self.renaming_tab = None;
            self.focus.focus(window, cx);
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.confirm.is_some() && stroke.key.as_str() == "escape" {
            self.confirm = None;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.usage_open && !self.usage_closing && stroke.key.as_str() == "escape" {
            self.close_usage(cx);
            cx.stop_propagation();
            return;
        }
        if self.worktree_modal.is_some() && stroke.key.as_str() == "escape" {
            self.worktree_modal = None;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if stroke.key == "escape"
            && self.right_panel_visible_on_top(cx)
            && self.current_right_panel_mode(cx) == RightPanelMode::Files
            && let Some((ws, path)) = self.save_as_target.clone()
        {
            let saving = self
                .store
                .read(cx)
                .draft_for(&ws, &path)
                .is_some_and(|d| d.saving);
            if !saving {
                self.save_as_target = None;
                self.store
                    .update(cx, |s, _| s.set_save_as_open(&ws, &path, false));
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        // Bloqueia vazamento de digitação/setas/1..9/Enter/Esc dos campos do editor,
        // do navegador e do terminal lateral para `pending_questions`.
        if self.editor_input_focused(window, cx) {
            return;
        }
        let sidebar_term_focused = self.right_panel_visible_on_top(cx)
            && self.current_right_panel_mode(cx) == RightPanelMode::Terminal
            && self.sidebar_terminal_focus.is_focused(window);
        let browser_focused = self.right_panel_visible_on_top(cx)
            && self.current_right_panel_mode(cx) == RightPanelMode::Browser
            && (self.browser_focus.is_focused(window)
                || self
                    .browser_url
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window));
        let rp_picker_focused = self.right_panel_visible_on_top(cx)
            && self.current_right_panel_mode(cx) == RightPanelMode::Picker
            && self.right_panel_focus.is_picker_focused(window);
        let rp_unavail_focused = self.right_panel_visible_on_top(cx)
            && self.current_right_panel_mode(cx) == RightPanelMode::Browser
            && !self.store.read(cx).browser_live()
            && self.right_panel_focus.is_browser_unavail_focused(window);
        let settings_ctrl_focused = self.reduced_motion_focus.is_focused(window);
        let rp_control_focused = rp_picker_focused || rp_unavail_focused || settings_ctrl_focused;
        if rp_control_focused
            && !stroke.modifiers.control
            && !stroke.modifiers.alt
            && !stroke.modifiers.platform
        {
            match stroke.key.as_str() {
                "tab" if rp_picker_focused => {
                    self.right_panel_focus
                        .cycle_picker(!stroke.modifiers.shift, window, cx);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "down" if rp_picker_focused => {
                    self.right_panel_focus.cycle_picker(true, window, cx);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "up" if rp_picker_focused => {
                    self.right_panel_focus.cycle_picker(false, window, cx);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                "tab" | "left" | "right" if rp_unavail_focused => {
                    self.right_panel_focus.cycle_browser_unavail(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        let target_question_thread = self.chat_target(cx);
        let text_focused = self.text_input_focused(window, cx);
        let login_term_active = self.login_terminal_active(cx);
        if !self.has_modal_overlay()
            && !text_focused
            && !sidebar_term_focused
            && !browser_focused
            && !rp_control_focused
            && let Some(focused) = target_question_thread
            && let Some(req) = self.store.read(cx).pending_questions.get(&focused).cloned()
            && let Some(draft) = self.question_drafts.get(&focused)
            && !draft.is_other_focused(window, cx)
        {
            let step = draft.state.step;
            let key = stroke.key.as_str();
            if let Some(q) = req.questions.get(step) {
                match key {
                    "up" => {
                        if let Some(draft) = self.question_drafts.get_mut(&focused) {
                            draft.state.move_cursor(q, -1);
                            cx.notify();
                        }
                        cx.stop_propagation();
                        return;
                    }
                    "down" => {
                        if let Some(draft) = self.question_drafts.get_mut(&focused) {
                            draft.state.move_cursor(q, 1);
                            cx.notify();
                        }
                        cx.stop_propagation();
                        return;
                    }
                    "enter" => {
                        self.question_advance_or_submit(&focused, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    "escape" => {
                        self.cancel_question(&focused, cx);
                        cx.stop_propagation();
                        return;
                    }
                    k if k.len() == 1 => {
                        if let Some(d) = k.chars().next().and_then(|c| c.to_digit(10))
                            && (1..=9).contains(&d)
                        {
                            let idx = (d - 1) as usize;
                            if idx <= q.options.len() {
                                self.select_question_option(&focused, idx, window, cx);
                                cx.stop_propagation();
                                return;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if self.bots_key(event, window, cx) {
            cx.stop_propagation();
            return;
        }
        if stroke.key.as_str() == "escape"
            && (self.pane_drag.is_some() || self.region_drag.is_some())
        {
            self.pane_drag = None;
            self.region_drag = None;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if stroke.key.as_str() == "escape" && self.env_card_open {
            self.close_env_card(cx);
            cx.stop_propagation();
            return;
        }
        if stroke.key.as_str() == "escape" && self.close_float(cx) {
            cx.stop_propagation();
            return;
        }
        let mods = stroke.modifiers;
        if mods.control && mods.alt && mods.shift && stroke.key.as_str() == "r" {
            self.trigger_kill_switch(cx);
            cx.stop_propagation();
            return;
        }
        if mods.platform {
            return;
        }
        if mods.control && !mods.shift && !mods.alt {
            match stroke.key.as_str() {
                "k" => {
                    self.toggle_palette(window, cx);
                    cx.stop_propagation();
                    return;
                }
                "b" => {
                    self.toggle_review(cx);
                    cx.stop_propagation();
                    return;
                }
                "," => {
                    if self.settings_open {
                        self.close_settings(cx);
                    } else {
                        self.open_settings(cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "u" => {
                    if self.usage_open && !self.usage_closing {
                        self.close_usage(cx);
                    } else {
                        self.open_usage(cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "\\" => {
                    self.collapsed = !self.collapsed;
                    self.sidebar_anim += 1;
                    self.sidebar_animate = true;
                    self.persist_prefs(cx);
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        if mods.control && mods.shift && !self.assistant_open {
            match stroke.key.as_str() {
                "t" => return self.store.update(cx, |s, _| s.new_default_thread()),
                // A repetição do teclado ao segurar não alterna de novo.
                "m" => {
                    if !event.is_held {
                        self.dictation_key_down(window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "d" => return self.store.update(cx, |s, cx| s.toggle_split(cx)),
                "w" => {
                    if let Some(id) = self.store.read(cx).focused.clone() {
                        self.close_tab(id, window, cx);
                    }
                    return;
                }
                _ => {}
            }
        }
        if mods.control || mods.alt {
            let mut parts = Vec::with_capacity(4);
            if mods.control {
                parts.push("ctrl");
            }
            if mods.alt {
                parts.push("alt");
            }
            if mods.shift {
                parts.push("shift");
            }
            let key = stroke.key.to_ascii_lowercase();
            parts.push(&key);
            let normalized = parts.join("+");
            let matched = self
                .store
                .read(cx)
                .active_plugin_keybindings()
                .into_iter()
                .find(|(_, kb)| kb.keys == normalized);
            if let Some((plugin_id, kb)) = matched {
                if let Some(cmd_id) = kb.command {
                    self.store
                        .update(cx, |s, _| s.plugin_command_exec(&plugin_id, &cmd_id));
                } else if let Some(blk_id) = kb.block {
                    self.store
                        .update(cx, |s, _| s.open_plugin_block(&plugin_id, &blk_id));
                }
                cx.stop_propagation();
                return;
            }
        }
        if self.has_modal_overlay_except_settings()
            || text_focused
            || self.editor_input_focused(window, cx)
            || browser_focused
            || rp_control_focused
            || (self.assistant_open && !sidebar_term_focused && !login_term_active)
        {
            return;
        }
        let target_term = if self.settings_open || self.onboarding.is_some() {
            login_term_active
                .then(|| self.store.read(cx).login_terminal.clone())
                .flatten()
        } else if sidebar_term_focused {
            self.store.read(cx).active_sidebar_terminal.clone()
        } else {
            self.store.read(cx).focused.clone()
        };
        let Some(id) = target_term else {
            return;
        };
        let Some(screen) = self.store.read(cx).screens.get(&id) else {
            return;
        };
        let (app_cursor, bracketed, alt) =
            (screen.app_cursor, screen.bracketed_paste, screen.alt_screen);
        let page = screen.lines.len() as i32 - 1;

        if mods.shift && !alt && matches!(stroke.key.as_str(), "pageup" | "pagedown") {
            let lines = if stroke.key == "pageup" { page } else { -page };
            self.store.update(cx, |s, _| s.scroll(&id, lines));
        } else if mods.control && mods.shift && stroke.key == "c" {
            self.store.update(cx, |s, _| s.copy_selection(&id));
        } else {
            // No terminal de login (Configurações) `Ctrl+V` cola, como em qualquer campo.
            let paste = mods.control && stroke.key == "v" && (mods.shift || self.settings_open);
            let bytes = if paste {
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .map(|text| keys::paste(&text, bracketed))
            } else {
                keys::encode(
                    &Key {
                        key: &stroke.key,
                        text: stroke.key_char.as_deref(),
                        control: mods.control,
                        alt: mods.alt,
                        shift: mods.shift,
                    },
                    app_cursor,
                )
            };
            let Some(bytes) = bytes else {
                return;
            };
            self.store.update(cx, |s, _| s.input(&id, &bytes));
        }
        cx.stop_propagation();
    }

    /// A roda do mouse anda em saltos; na conversa o salto vira movimento. O touchpad já é
    /// contínuo e segue direto.
    pub(crate) fn scroll_chat(
        &mut self,
        thread: &str,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta = event.delta.pixel_delta(window.line_height()).y;
        if self.reduced_motion || event.delta.precise() || delta == px(0.) {
            return;
        }
        let Some(composer) = self.composers.get_mut(thread) else {
            return;
        };
        cx.stop_propagation();
        if composer.wheel(delta, std::time::Instant::now()) {
            self.glide_chat(thread.to_owned(), window, cx);
        }
    }

    fn glide_chat(&mut self, thread: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_next_frame(window, move |this, window, cx| {
            let Some(composer) = this.composers.get_mut(&thread) else {
                return;
            };
            let more = composer.glide(std::time::Instant::now());
            cx.notify();
            if more {
                this.glide_chat(thread, window, cx);
            }
        });
    }

    pub(super) fn on_scroll(&mut self, id: &str, event: &ScrollEvent, cx: &mut Context<Self>) {
        let line = px(LINE_HEIGHT);
        self.scroll += event.delta.pixel_delta(line).y / line;
        let lines = self.scroll.trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scroll -= lines as f32;
        self.store.update(cx, |store, _| {
            let Some(screen) = store.screens.get(id) else {
                return;
            };
            if !screen.alt_screen {
                return store.scroll(id, lines);
            }
            // Em tela cheia (less, vim) a roda vira setas.
            let key = match (lines > 0, screen.app_cursor) {
                (true, false) => "\x1b[A",
                (true, true) => "\x1bOA",
                (false, false) => "\x1b[B",
                (false, true) => "\x1bOB",
            };
            let bytes = key.repeat(lines.unsigned_abs().min(50) as usize);
            store.input(id, bytes.as_bytes());
        });
    }

    fn commit_tab_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.renaming_tab.take() else {
            return;
        };
        let title = self.rename_tab_input.read(cx).value().to_string();
        self.store.update(cx, |s, cx| s.rename_tab(&id, &title, cx));
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn start_tab_rename(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_menu = None;
        let Some(title) = self
            .store
            .read(cx)
            .all_tabs()
            .into_iter()
            .find(|t| t.id == id)
            .map(|t| t.title)
        else {
            return;
        };
        self.pane_drag = None;
        self.renaming_from = None;
        self.renaming_tab = Some(id);
        // O campo fica na barra lateral: recolhida, não há onde escrever.
        if self.collapsed {
            self.collapsed = false;
            self.sidebar_anim += 1;
            self.sidebar_animate = true;
            self.persist_prefs(cx);
        }
        self.rename_tab_input.update(cx, |input, cx| {
            input.set_value(title, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }
}

fn is_active_usage_provider(
    usage_provider_id: &str,
    focused_thread_provider_id: Option<&str>,
) -> bool {
    focused_thread_provider_id == Some(usage_provider_id)
}

fn has_quota_windows(windows: &[flux_protocol::UsageWindow]) -> bool {
    windows.iter().any(|w| {
        w.label != "Contexto ativo" && w.label != "Active context" && w.used_percent.is_some()
    })
}

fn cli_interactive_command(provider_id: &str, acp_command: &[String]) -> Vec<String> {
    match provider_id {
        "claude" => vec!["claude".into()],
        "codex" => vec!["codex".into()],
        "antigravity" => vec!["agy".into()],
        "grok" => vec!["grok".into()],
        "pi" => vec!["omp".into()],
        "opencode" => acp_command
            .first()
            .cloned()
            .map(|bin| vec![bin])
            .unwrap_or_else(|| vec!["opencode-cli".into()]),
        _ => acp_command
            .first()
            .cloned()
            .map(|bin| vec![bin])
            .unwrap_or_default(),
    }
}

fn tab_icon(store: &Store, tab: &Tab) -> &'static str {
    if tab.plugin {
        return "settings";
    }
    if !tab.chat {
        return "term";
    }
    store
        .threads
        .iter()
        .find(|t| t.id == tab.id)
        .map(|t| provider_icon(&t.provider_id))
        .unwrap_or("agent")
}

fn project_credentials(store: &Store, project_id: &str) -> usize {
    store
        .vault_entries
        .iter()
        .filter(|e| e.project_id.as_deref() == Some(project_id))
        .count()
}

fn workspace_name(store: &Store, workspace: &Workspace) -> String {
    let project = store.projects.iter().find(|p| p.id == workspace.project_id);
    match project {
        Some(project) if !workspace.is_worktree => project.name.clone(),
        _ => workspace.name.clone(),
    }
}

impl Shell {
    /// Há uma borda de painel sendo arrastada.
    pub(crate) fn resizing(&self) -> bool {
        self.drag.is_some()
    }

    fn editor_input_focused(&self, window: &Window, cx: &App) -> bool {
        if !self.right_panel_visible_on_top(cx)
            || self.current_right_panel_mode(cx) != RightPanelMode::Files
        {
            return false;
        }
        self.file_editor
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
            || self
                .save_as_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self
                .file_search
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
    }

    pub(crate) fn prompt_restart_daemon_for_ui_auth(&mut self, cx: &mut Context<Self>) {
        self.confirm = Some(ConfirmModal {
            title: tr!(
                "Reiniciar daemon para autenticar",
                "Restart daemon to authenticate"
            ),
            detail: tr!(
                "Reiniciar o daemon encerra terminais e agentes ativos. Seus rascunhos no editor serão preservados em memória.",
                "Restarting the daemon stops active terminals and agents. Your editor drafts are preserved in memory."
            ),
            confirm_label: tr!("Reiniciar daemon", "Restart daemon"),
            destructive: false,
            action: ConfirmAction::RestartDaemonForUiAuth,
        });
        self.confirm_anim = self.confirm_anim.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn copy_visual(&mut self, visual: &crate::visual::Visual, cx: &mut Context<Self>) {
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&visual.png));
            return;
        }
        let png = visual.png.clone();
        let store = self.store.clone();
        cx.spawn(async move |_, cx| {
            let copied = cx
                .background_executor()
                .spawn(async move { crate::visual::copy_on_wayland(&png.bytes) })
                .await;
            if copied.is_err() {
                store.update(cx, |s, cx| {
                    s.error = Some(
                        tr!(
                            "Para copiar imagens, instale o pacote wl-clipboard.",
                            "To copy images, install the wl-clipboard package."
                        )
                        .to_string(),
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn save_visual(&mut self, visual: &crate::visual::Visual, cx: &mut Context<Self>) {
        let name = crate::visual::file_name(&visual.title);
        let receiver = cx.prompt_for_new_path(&crate::visual::downloads_dir(), Some(&name));
        let svg = visual.svg.clone();
        let store = self.store.clone();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(dest))) = receiver.await
                && let Err(err) = std::fs::write(&dest, svg)
            {
                store.update(cx, |s, cx| {
                    s.error = Some(trf!(
                        "Falha ao salvar o desenho: {err}",
                        "Failed to save the drawing: {err}"
                    ));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn expand_visual(&mut self, visual: &crate::visual::Visual, cx: &mut Context<Self>) {
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(&visual.png.bytes);
        self.preview_attachment = Some(flux_protocol::ChatAttachment {
            id: format!("visual-{}", visual.png.id()),
            label: visual.title.clone(),
            kind: "image".into(),
            path: format!("data:image/png;base64,{data}"),
            mime_type: "image/png".into(),
            size_bytes: visual.png.bytes.len() as u64,
        });
        cx.notify();
    }

    pub(crate) fn export_draft(&mut self, ws: &str, path: &str, cx: &mut Context<Self>) {
        let Some(content) = self
            .store
            .read(cx)
            .draft_for(ws, path)
            .map(|d| d.content.clone())
        else {
            return;
        };
        let suggested = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned);
        let dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&dir, suggested.as_deref());
        let store = self.store.clone();
        let ws_owned = ws.to_owned();
        let path_owned = path.to_owned();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(dest))) = receiver.await {
                if let Err(err) = std::fs::write(&dest, content.as_bytes()) {
                    store.update(cx, |s, cx| {
                        s.error = Some(trf!(
                            "Falha ao exportar rascunho: {err}",
                            "Failed to export draft: {err}"
                        ));
                        cx.notify();
                    });
                } else {
                    store.update(cx, |s, cx| {
                        s.discard_draft(&ws_owned, &path_owned);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub(crate) fn on_window_should_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.allow_window_close || !self.store.read(cx).has_unsaved_drafts() {
            return true;
        }
        self.close_modal_open = true;
        self.close_modal_anim = self.close_modal_anim.wrapping_add(1);
        self.close_modal_focus.focus(window, cx);
        cx.notify();
        false
    }

    pub(crate) fn request_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_window_should_close(window, cx) {
            window.remove_window();
        }
    }

    pub(crate) fn discard_active_file(
        &mut self,
        ws: &str,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.store.update(cx, |s, _| s.discard_draft(ws, path));
        self.save_as_target = None;
        self.editor_target = None;
        self.sync_file_editor(window, cx);
        cx.notify();
    }

    pub(crate) fn reload_active_file(
        &mut self,
        ws: &str,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.store.update(cx, |s, _| s.reload_file(ws, path));
        self.save_as_target = None;
        self.editor_target = None;
        self.sync_file_editor(window, cx);
        cx.notify();
    }

    pub(crate) fn open_save_as(
        &mut self,
        ws: &str,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let suggested = crate::state::suggest_copy_path(path);
        self.store
            .update(cx, |s, _| s.set_save_as_open(ws, path, true));
        self.save_as_target = Some((ws.to_owned(), path.to_owned()));
        self.save_as_input.update(cx, |input, cx| {
            input.set_value(suggested, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn confirm_save_as(&mut self, ws: &str, path: &str, cx: &mut Context<Self>) {
        let new_path = self.save_as_input.read(cx).value().to_string();
        self.store
            .update(cx, |s, _| s.save_draft_as(ws, path, new_path));
        cx.notify();
    }

    fn sync_file_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (close_ready, focus_target, open_orphans) = self.store.update(cx, |s, _| {
            let ready = s.close_ready;
            s.close_ready = false;
            let orphans = s.open_orphan_recovery;
            s.open_orphan_recovery = false;
            (ready, s.close_focus_target.take(), orphans)
        });

        if close_ready {
            self.allow_window_close = true;
            self.close_modal_open = false;
            window.remove_window();
            return;
        }
        if open_orphans {
            self.close_modal_open = false;
            self.close_settings(cx);
            self.right_panel_picker_for = None;
            self.browser_temp_for = None;
            let place = self.review_place.dock_place();
            self.store.update(cx, |s, _| {
                s.dock_active.remove(&place);
            });
            if let Some(pid) = self.store.read(cx).focused_project() {
                self.right_panel_modes
                    .insert(pid, RightPanelMode::Files.as_str().into());
            } else {
                self.fallback_right_mode = RightPanelMode::Files;
            }
            self.sync_panel_project(cx);
            if !self.review_open || self.review_closing {
                self.open_review(cx);
            }
            self.editor_target = None;
        }
        if let Some((ws, path)) = focus_target {
            self.close_modal_open = false;
            self.close_settings(cx);
            let ws_exists = self.store.read(cx).workspaces.iter().any(|w| w.id == ws);
            let place = self.review_place.dock_place();
            if ws_exists {
                self.store.update(cx, |s, cx| {
                    if s.focused_workspace().as_deref() != Some(ws.as_str()) {
                        s.select_workspace(Some(ws.clone()), cx);
                        // Se o workspace alvo não tem abas em multi-pane, força foco lógico nele.
                        if s.focused_workspace().as_deref() != Some(ws.as_str()) {
                            s.workspace = Some(ws.clone());
                            s.focused = None;
                        }
                    }
                    s.open_file(path);
                });
            }
            self.store.update(cx, |s, _| {
                s.dock_active.remove(&place);
            });
            self.right_panel_picker_for = None;
            self.browser_temp_for = None;
            if let Some(pid) = self.store.read(cx).focused_project() {
                self.right_panel_modes
                    .insert(pid, RightPanelMode::Files.as_str().into());
            } else {
                self.fallback_right_mode = RightPanelMode::Files;
            }
            self.sync_panel_project(cx);
            if !self.review_open || self.review_closing {
                self.open_review(cx);
            }
            self.editor_target = None;
        }

        // Recalcula `desired` APÓS aplicar `focus_target` para evitar ler estado obsoleto.
        let desired = {
            let s = self.store.read(cx);
            s.active_file_key().and_then(|(ws, path)| {
                if let Some(draft) = s.draft_for(&ws, &path) {
                    Some((ws, path, draft.content.clone()))
                } else if s.ws_file_ws.as_deref() == Some(ws.as_str())
                    && let Some(fc) = s.ws_file.as_ref()
                    && fc.path == path
                    && fc.is_editable()
                {
                    Some((ws, path, fc.content.clone()))
                } else {
                    None
                }
            })
        };

        if let Some(ref sat) = self.save_as_target {
            let still_open = self
                .store
                .read(cx)
                .draft_for(&sat.0, &sat.1)
                .is_some_and(|d| d.save_as_open);
            if !still_open {
                self.save_as_target = None;
            }
        }
        let Some((ws, path, text)) = desired else {
            self.editor_target = None;
            return;
        };
        let next_key = (ws, path);
        let key_changed = self.editor_target.as_ref() != Some(&next_key);
        let value_changed = self.file_editor.read(cx).value().as_ref() != text.as_str();
        if key_changed || value_changed {
            self.editor_target = Some(next_key);
            self.editor_syncing = true;
            self.file_editor.update(cx, |ed, cx| {
                ed.set_value(text, window, cx);
            });
            self.editor_syncing = false;
        }
    }

    fn unsaved_close_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let (drafts, saving) = {
            let s = self.store.read(cx);
            let list: Vec<(String, crate::state::DraftStatus)> = s
                .unsaved_drafts()
                .into_iter()
                .map(|d| (d.path.clone(), d.status))
                .collect();
            (list, s.close_pending)
        };
        let count = drafts.len();
        let has_conflict = drafts
            .iter()
            .any(|(_, st)| *st == crate::state::DraftStatus::Conflict);
        let file_noun = if count == 1 {
            tr!("arquivo", "file")
        } else {
            tr!("arquivos", "files")
        };
        let summary = if has_conflict {
            trf!(
                "Há {count} {file_noun} com alterações pendentes (incluindo conflitos).",
                "{count} {file_noun} with pending changes (including conflicts)."
            )
        } else {
            trf!(
                "Há {count} {file_noun} com alterações não salvas.",
                "{count} {file_noun} with unsaved changes."
            )
        };
        let anim_id = SharedString::from(format!("close-modal-{}", self.close_modal_anim));
        let rows: Vec<_> = drafts
            .iter()
            .take(5)
            .map(|(path, status)| {
                let conflict = *status == crate::state::DraftStatus::Conflict;
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(crate::theme::radius::MD))
                    .bg(rgb(theme.hover))
                    .child(
                        div()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(rgb(theme.fg))
                            .child(path.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if conflict { theme.warn } else { theme.acc }))
                            .child(if conflict {
                                tr!("Conflito", "Conflict")
                            } else {
                                tr!("Não salvo", "Unsaved")
                            }),
                    )
            })
            .collect();
        let extra = count.saturating_sub(5);

        backdrop("close-unsaved-backdrop")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !this.store.read(cx).close_pending {
                        this.close_modal_open = false;
                        this.focus.focus(window, cx);
                        cx.notify();
                    }
                }),
            )
            .child(
                dialog("close-unsaved-card", theme, 420.)
                    .key_context(TERMINAL_CONTEXT)
                    .track_focus(&self.close_modal_focus)
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(tr!("Alterações não salvas", "Unsaved changes")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(rgb(theme.mut_))
                                    .child(summary),
                            ),
                    )
                    .child(div().flex().flex_col().gap(px(4.)).children(rows).when(
                        extra > 0,
                        |col| {
                            col.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme.mut_))
                                    .child(trf!("+{extra} arquivo(s)", "+{extra} file(s)")),
                            )
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .pt_1()
                            .child(
                                button(
                                    "close-unsaved-cancel",
                                    theme,
                                    ButtonKind::Secondary,
                                    tr!("Cancelar", "Cancel"),
                                )
                                .debug_selector(|| "close-unsaved-cancel".to_owned())
                                .when(!saving, |b| {
                                    b.on_click(cx.listener(|this, _, window, cx| {
                                        this.close_modal_open = false;
                                        this.focus.focus(window, cx);
                                        cx.notify();
                                    }))
                                })
                                .when(saving, |b| b.opacity(0.55)),
                            )
                            .child(
                                button(
                                    "close-unsaved-discard",
                                    theme,
                                    ButtonKind::Secondary,
                                    tr!("Descartar", "Discard"),
                                )
                                .text_color(rgb(theme.bad))
                                .border_color(rgb(theme.bad))
                                .debug_selector(|| "close-unsaved-discard".to_owned())
                                .when(!saving, |b| {
                                    b.on_click(cx.listener(|this, _, window, cx| {
                                        this.store.update(cx, |s, _| {
                                            s.discard_all_drafts_for_close();
                                        });
                                        this.allow_window_close = true;
                                        this.close_modal_open = false;
                                        window.remove_window();
                                    }))
                                })
                                .when(saving, |b| b.opacity(0.55)),
                            )
                            .child(
                                button(
                                    "close-unsaved-save",
                                    theme,
                                    ButtonKind::Primary,
                                    if saving {
                                        tr!("Salvando…", "Saving…")
                                    } else {
                                        tr!("Salvar", "Save")
                                    },
                                )
                                .debug_selector(|| "close-unsaved-save".to_owned())
                                .when(!saving, |b| {
                                    b.on_click(cx.listener(|this, _, window, cx| {
                                        let can_close =
                                            this.store.update(cx, |s, _| s.begin_close_save());
                                        if can_close {
                                            this.allow_window_close = true;
                                            this.close_modal_open = false;
                                            window.remove_window();
                                        } else {
                                            this.sync_file_editor(window, cx);
                                            cx.notify();
                                        }
                                    }))
                                })
                                .when(saving, |b| b.opacity(0.7)),
                            ),
                    )
                    .with_animation(anim_id, motion::anim(motion::DURATION_MS), |el, delta| {
                        el.mt(px(12.0 * (1.0 - delta))).opacity(delta)
                    }),
            )
    }
    fn vault_hidden_by_overlay(&self) -> bool {
        !self.assistant_open
            || self.settings_open
            || self.palette_open
            || self.usage_open
            || self.new_open
            || self.diff_modal_open
            || self.worktree_modal.is_some()
            || self.close_modal_open
            || self.confirm.is_some()
            || self.preview_attachment.is_some()
    }
    fn sync_vault_overlay_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.vault_clear_pending || (self.vault_open && self.vault_hidden_by_overlay()) {
            self.vault_clear_pending = false;
            self.vault_open = false;
            self.vault_form.clear_secret(window, cx);
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.shell_render_count = self.shell_render_count.wrapping_add(1);
        }
        self.sync_vault_overlay_clear(window, cx);
        if self.renaming_tab.is_none() {
            self.renaming_from = None;
        } else {
            let focused = self.store.read(cx).focused.clone();
            if *self.renaming_from.get_or_insert_with(|| focused.clone()) != focused {
                self.renaming_tab = None;
                self.focus.focus(window, cx);
            }
        }
        let github_page_open =
            self.settings_open && self.settings_section == SettingsSection::Plugins;
        if self.store.read(cx).github_page_open != github_page_open {
            self.store
                .update(cx, |store, _| store.github_page_open = github_page_open);
        }
        if self.store.read(cx).assistant_open != self.assistant_open {
            let open = self.assistant_open;
            self.store.update(cx, |store, _| {
                store.assistant_open = open;
                if open {
                    store.ensure_assistant_loaded();
                }
            });
        }
        if self.drag.is_none()
            && self.float_drag.is_none()
            && self.region_drag.is_none()
            && self.pane_drag.is_none()
        {
            self.drain_plugin_app_actions(window, cx);
            self.sync_theme(window, cx);
            self.adopt_new_bot(cx);
            self.sync_bot_form(window, cx);
            self.sync_bot_work_form(window, cx);
            self.sync_bots(cx);
            self.sync_composers(window, cx);
            self.sync_commit_form(window, cx);
            self.sync_question_drafts(window, cx);
            self.sync_credential_drafts(window, cx);
            self.sync_plugin_inputs(window, cx);
            self.sync_file_editor(window, cx);
            self.sync_right_panel_state(window, cx);
            self.sync_slots_to_daemon(cx);
        }
        self.sync_continuous_animations(window, cx);
        let theme = self.theme;
        let view = &self.store.read(cx).browser;
        if view.open
            && !self
                .browser_url
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            && self.browser_url.read(cx).value().as_ref() != view.url.as_str()
        {
            let url = view.url.clone();
            self.browser_url
                .update(cx, |input, cx| input.set_value(url, window, cx));
        }
        let shot = self.store.read(cx).browser.shot.as_ref();
        if let Some(old) = self.browser_image.take()
            && shot.is_none_or(|s| !Arc::ptr_eq(&old, &s.image))
        {
            let _ = window.drop_image(old);
        }
        self.browser_image = shot.map(|s| s.image.clone());
        let error = self.store.read(cx).error.clone();
        let main_stage = {
            let stage = if self.settings_open {
                let (providers, orchestrators, plugins, official, login_term) = {
                    let s = self.store.read(cx);
                    (
                        s.providers.clone(),
                        s.orchestrators.clone(),
                        s.plugins.clone(),
                        s.official.clone(),
                        s.login_terminal.clone(),
                    )
                };
                let voice_section = (self.settings_section == SettingsSection::Voice)
                    .then(|| crate::blocks::settings::voice_settings_section(self, theme, cx));
                settings_view(
                    &self.flux_form,
                    &providers,
                    &orchestrators,
                    self.confirm_delete_orch.as_deref(),
                    &plugins,
                    &official,
                    self.confirm_delete_plugin.as_deref(),
                    self.settings_section,
                    self.settings_section_anim,
                    voice_section,
                    self.prefs.language.as_deref(),
                    self.theme_pref,
                    self.prefs.plugin_theme.as_deref(),
                    &self.font_family,
                    self.font_size,
                    self.reduced_motion,
                    &self.reduced_motion_focus,
                    (
                        self.prefs.notifications.unwrap_or(true),
                        self.prefs.notification_sound.unwrap_or(true),
                    ),
                    &self.prefs.slots,
                    &self.account_base,
                    &self.account_input,
                    &self.github_input,
                    self.github_form_open,
                    login_term.as_deref(),
                    self.settings_anim,
                    &self.store,
                    &self.updater,
                    window,
                    theme,
                    cx,
                )
            } else if self.assistant_open {
                self.bots_view(cx)
            } else {
                self.panes(cx).into_any_element()
            };
            // O palco é um painel: cabeçalho e conteúdo juntos; os lados flutuam à parte.
            let win_w: f32 = window.viewport_size().width.into();
            self.controls_in_dock = self.right_column_is_panel(win_w, cx);
            let tabbar_el = self.header(window, cx).into_any_element();
            let surface = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .px_1()
                .rounded(px(crate::theme::radius::XL))
                .bg(rgb(theme.pane))
                .overflow_hidden();
            let surface = if self.tabbar_edge == TabbarEdge::Top {
                surface.child(tabbar_el).child(stage)
            } else {
                surface.child(stage).child(tabbar_el)
            };
            let docked = self.dock_layout(surface.into_any_element(), window, cx);
            docked.into_any_element()
        };
        let main_col = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(main_stage)
            .children(error.map(|error| {
                // Erros do Git têm muitas linhas: altura limitada, rolagem e fechar.
                div()
                    .flex()
                    .flex_none()
                    .items_start()
                    .gap_2()
                    .mt_2()
                    .px_3()
                    .py_2()
                    .rounded(px(crate::theme::radius::XL))
                    .bg(rgb(theme.pane))
                    .child(
                        div()
                            .id("app-error")
                            .flex_1()
                            .min_w_0()
                            .max_h(px(112.))
                            .overflow_y_scroll()
                            .text_color(rgb(theme.bad))
                            .child(error),
                    )
                    .child(
                        icon_button("app-error-close", theme, "x", tr!("Fechar", "Close"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.error = None;
                                    cx.notify();
                                });
                                cx.notify();
                            })),
                    )
            }));

        let term_ctx = self.terminal_key_context_active(window, cx);
        let root = div()
            .relative()
            .flex()
            .when(self.sidebar_side == SidebarSide::Right, |root| {
                root.flex_row_reverse()
            })
            .size_full()
            .p_2()
            .when(self.collapsed, |root| root.gap_2())
            .bg(rgb(theme.bg))
            .text_color(rgb(theme.fg))
            .font_family(
                resolved_font_family(&self.font_family)
                    .unwrap_or(UI_FONT)
                    .to_owned(),
            )
            .text_size(px(self.font_size))
            .when(term_ctx, |root| root.key_context(TERMINAL_CONTEXT))
            .track_focus(&self.focus)
            .on_key_up(
                cx.listener(|this, event: &gpui_kit::KeyUpEvent, window, cx| {
                    if event.keystroke.key == "m" {
                        this.dictation_key_up(window, cx);
                    }
                }),
            )
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                // Esc fecha a imagem em tela cheia, esteja o foco onde estiver.
                if event.keystroke.key == "escape" && this.bot_work_panel.take().is_some() {
                    this.focus.focus(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if event.keystroke.key == "escape" && this.agent_window.is_some() {
                    this.close_agent_window(cx);
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "escape" && this.preview_attachment.take().is_some() {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if event.keystroke.key == "escape" && this.cancel_dictation(cx) {
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if this.close_modal_open {
                    if event.keystroke.key == "escape" && !this.store.read(cx).close_pending {
                        this.close_modal_open = false;
                        this.focus.focus(window, cx);
                        cx.notify();
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                // Garante Tab/Shift-Tab reais mesmo antes de um re-render quando controles de
                // picker, browser indisponível, orquestração ou movimento reduzido recebem foco
                // (evita NoAction de TERMINAL_CONTEXT e vazamento para PTY/pending_questions).
                let stroke = &event.keystroke;
                if stroke.key == "tab"
                    && !stroke.modifiers.control
                    && !stroke.modifiers.alt
                    && !stroke.modifiers.platform
                    && !this.has_modal_overlay_except_settings()
                {
                    let on_top = this.right_panel_visible_on_top(cx);
                    let mode = this.current_right_panel_mode(cx);
                    let rp_picker_focused = on_top
                        && mode == RightPanelMode::Picker
                        && this.right_panel_focus.is_picker_focused(window);
                    let rp_unavail_focused = on_top
                        && mode == RightPanelMode::Browser
                        && !this.store.read(cx).browser_live()
                        && this.right_panel_focus.is_browser_unavail_focused(window);
                    if rp_picker_focused {
                        this.right_panel_focus
                            .cycle_picker(!stroke.modifiers.shift, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    } else if rp_unavail_focused {
                        this.right_panel_focus.cycle_browser_unavail(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    } else if this.reduced_motion_focus.is_focused(window) {
                        if stroke.modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            }))
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.drag_to(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_drag(cx)),
            )
            .children(self.theme_bg.clone().map(|(path, alpha)| {
                img(path)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .opacity(alpha)
            }))
            .child(self.sidebar(cx))
            .when(!self.collapsed, |root| {
                root.child(self.handle(Edge::Sidebar, self.sidebar_width, cx))
            })
            .child(main_col)
            .child(self.float_layer.clone())
            .children(self.region_drop_zones())
            .children(self.kill_switch_toast_view(cx))
            .children(self.plugin_toasts_view(cx))
            .children(update_notice(&self.updater, theme, cx))
            .children(self.onboarding_layer(theme, cx))
            .when(self.usage_open, |root| root.child(self.usage_modal(cx)))
            .children({
                let still = self.exit_still(cx);
                let shown = self
                    .leaving
                    .borrow_mut()
                    .worktree
                    .follow(self.worktree_modal.clone(), still);
                shown.map(|(_, k)| self.fade(self.worktree_modal_view(cx).into_any_element(), k))
            })
            .when(self.palette_open, |root| {
                let query = self.palette_input.read(cx).value().to_string();
                let items = build_palette_items(self.store.read(cx), &query);
                let sel = self.palette_idx.min(items.len().saturating_sub(1));
                root.child(palette_modal(
                    &items,
                    sel,
                    &self.palette_input,
                    self.palette_anim,
                    self.palette_closing,
                    theme,
                    cx,
                ))
            })
            .when(self.new_open, |root| root.child(self.new_menu(window, cx)))
            .children({
                let still = self.exit_still(cx);
                let shown = self
                    .leaving
                    .borrow_mut()
                    .tab_menu
                    .follow(self.tab_menu.clone(), still);
                shown.map(|((id, at), k)| {
                    let menu = self.tab_context_menu(id, at, window, cx).into_any_element();
                    self.fade(exit::entering(menu, "tab-menu-in"), k)
                })
            })
            .when(self.diff_modal_open, |root| {
                let branch_mode = self.store.read(cx).review_branch;
                let (ws_status, ws_diff_rows, ws_diff_path) = {
                    let s = self.store.read(cx);
                    (
                        s.ws_status.clone(),
                        s.ws_diff_rows.clone(),
                        s.ws_diff_path.clone(),
                    )
                };
                root.child(diff_modal_view(
                    &ws_status,
                    &ws_diff_rows,
                    ws_diff_path.as_deref(),
                    branch_mode,
                    self.diff_modal_anim,
                    theme,
                    self.line_note.as_ref(),
                    &self.line_note_input,
                    cx,
                ))
            })
            .children({
                let still = self.exit_still(cx);
                let shown = self
                    .leaving
                    .borrow_mut()
                    .confirm
                    .follow(self.confirm.clone(), still);
                shown.map(|(modal, k)| {
                    let view = self.confirm_modal(&modal, cx).into_any_element();
                    self.fade(view, k)
                })
            })
            .children(self.github_confirm_view(cx))
            .children(self.bot_form_view(cx))
            .children(self.bot_work_view(cx))
            .children({
                let still = self.exit_still(cx);
                let shown = self
                    .leaving
                    .borrow_mut()
                    .unsaved
                    .follow(self.close_modal_open.then_some(()), still);
                shown.map(|((), k)| self.fade(self.unsaved_close_modal(cx).into_any_element(), k))
            })
            .children(self.rail_flyout_view(window, cx))
            .children(self.agent_window_view(cx))
            .children(
                self.preview_attachment
                    .clone()
                    .map(|att| attachments::lightbox_overlay(&att, theme, cx)),
            )
            .capture_action(cx.listener(Self::on_paste_action));
        // Saídas e grupos abrindo são calculados pelo relógio: pedem o quadro seguinte.
        if self.moving.take() {
            window.request_animation_frame();
        }
        capture_mention_keys(root, cx, Self::on_mention_key)
    }
}

/// Posição LSP (0-based, UTF-16) no final exato de `text`.
fn end_position(text: &str) -> InputPosition {
    let mut line = 0u32;
    let mut character = 0u32;
    for ch in text.chars() {
        if ch == '\n' {
            line += 1;
            character = 0;
        } else {
            character += ch.len_utf16() as u32;
        }
    }
    InputPosition::new(line, character)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod settings_tests;

#[cfg(test)]
mod input_guard_tests;
#[cfg(test)]
mod perf_tests;
