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

use flux_protocol::{AgentState, MemoryScope, QuestionResponse, Workspace};
use gpui_kit::component::{
    Theme as KitTheme, ThemeMode,
    input::{EditorState, Input, InputEvent, InputState, Position as InputPosition, TextareaState},
    tooltip::Tooltip,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

mod attention;
mod bot;
pub(crate) mod dictation;
pub(crate) fn is_attention_alert(window: AnyWindowHandle) -> bool {
    window.downcast::<attention::AttentionAlert>().is_some()
}
mod docks;
mod mention_keys;
pub(crate) mod right_panel;
mod slots;
mod tab_beam;
mod tab_strip;

use docks::{Edge, FloatDrag, FloatLayer};
use mention_keys::{MentionKey, capture_mention_keys};
use right_panel::{RightPanelFocus, RightPanelMode, resolve_mode, sanitize_persisted_modes};

use crate::blocks::chips::{Known, sync_chips};
use crate::blocks::mascot::{MascotMood, MascotView, derive_assistant_mood};
use crate::blocks::orchestration::{
    OrchCanvasView, OrchFocus, OrchLayout, OrchPhase, OrchSnapshot, OtherOrchSummary, orch_phase,
    orch_reopen_pill,
};
use slots::{PaneDrag, RegionDrag, RegionTarget, ReviewPlace, SidebarSide, TabbarEdge};

use crate::{
    blocks::{
        assistant, attachments,
        chat::{
            Composer, MentionItem, apply_mention, chat, composer_mention,
            mention_candidates_unified, mention_child_index, plugin_mention_candidates,
            project_mention_candidates, provider_icon, provider_label,
        },
        credentials::CredentialDraft,
        diff_card::{diff_card_view, diff_pill_view},
        env_card::env_card,
        git_actions::{CommitForm, git_actions},
        palette::{PaletteAction, build_palette_items, palette_modal},
        plugin_ui::{collect_input_specs, plugin_block_view},
        question::{QuestionDraft, QuestionState},
        review::diff_modal_view,
        settings::{SettingsSection, settings_view},
        terminal::terminal,
        vault::{self, VaultForm},
    },
    components::{icon, icon_button, row, square, state_glyph},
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

fn set_kit_mode(theme: Theme, window: &mut Window, cx: &mut App) {
    let mode = if theme.dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    KitTheme::change(mode, Some(window), cx);
}

#[derive(Clone)]
enum ConfirmAction {
    DeleteThread(String),
    RestartAssistant(String),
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

pub struct Shell {
    pub(crate) store: Entity<Store>,
    updater: Entity<Updater>,
    theme_pref: ThemePref,
    theme: Theme,
    theme_bg: Option<(PathBuf, f32)>,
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
    env_card_open: bool,
    /// Janela larga o bastante para a coluna fixa dos cards.
    rail: bool,
    diff_modal_open: bool,
    diff_modal_closing: bool,
    diff_modal_anim: u64,
    diff_modal_close_gen: u64,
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
    /// Menu de contexto da aba: id e posição do clique direito.
    tab_menu: Option<(String, Point<Pixels>)>,
    /// Workspace dono do rascunho do commit.
    commit_ws: Option<String>,
    commit_open: bool,
    commit_message: Entity<TextareaState>,
    commit_branch: Entity<InputState>,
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
    pub(crate) expanded_agent_lists: HashSet<String>,
    /// Card de orquestração: conversas minimizadas, saindo e geração de timers.
    pub(crate) orch_minimized: HashSet<String>,
    orch_closing: HashSet<String>,
    orch_timers: HashMap<String, Task<()>>,
    orch_dismiss_gen: HashMap<String, u64>,
    /// Override temporário de `Orquestração` na sidebar direita escopado por contexto.
    pub(crate) orch_panel_for: Option<OrchContext>,
    /// Indica que a sidebar direita foi aberta automaticamente pela orquestração (não persiste `review_open`).
    pub(crate) review_auto_opened: bool,
    /// `task_id`s já dispensados da abertura automática neste ciclo.
    orch_auto_dismissed: HashSet<String>,
    /// Redução de animações contínuas (preferência do usuário ou do SO).
    pub(crate) reduced_motion: bool,
    /// Visibilidade e ativação reais da janela informadas pelos observers do GPUI.
    pub(crate) window_visible: bool,
    pub(crate) window_active: bool,
    _window_vis_sub: Subscription,
    /// Entidades em cache das animações contínuas, dirigidas por timer único coordenado (~20 FPS).
    pub(crate) assistant_mascot: Entity<MascotView>,
    pub(crate) orch_mascot: Entity<MascotView>,
    pub(crate) orch_canvas: Entity<OrchCanvasView>,
    continuous_anim_task: Option<Task<()>>,
    continuous_anim_start: Instant,
    pub(crate) continuous_anim_ticks: u64,
    _window_act_sub: Subscription,
    _attention_sub: Subscription,
    floating_ok: bool,
    attention_open: bool,
    attention_popup: Option<WindowHandle<attention::AttentionAlert>>,
    attention_opening: bool,
    alert_keys: HashSet<String>,
    alert_seen: HashSet<String>,
    pub(crate) orch_focus: OrchFocus,
    pub(crate) reduced_motion_focus: FocusHandle,
    #[cfg(test)]
    pub(crate) force_window_active: Option<bool>,
    #[cfg(test)]
    pub(crate) shell_render_count: u64,
    #[cfg(test)]
    pub(crate) orch_snapshot_count: std::cell::Cell<u64>,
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
    tabs_scroll: ScrollHandle,
    /// Aba focada já trazida para a área visível.
    tabs_focus: Option<String>,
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
    bot_panel_open: bool,
    bot_thread: Option<String>,
    /// Bots abertos no painel compacto, que ficam empilhados quando minimizados.
    bot_dock: Vec<String>,
    pub(crate) bookmarks_open: bool,
    bot_panel: Option<Entity<bot::BotConversation>>,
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

/// Contexto dono do override temporário do modo `Orquestração` na sidebar direita.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum OrchContext {
    Assistant,
    Project(String),
    NoProject,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = cx.new(Store::new);
        cx.observe(&store, |this, store, cx| {
            let rev = store.read(cx).prefs_rev;
            if rev != this.saved_prefs_rev {
                this.saved_prefs_rev = rev;
                this.persist_prefs(cx);
            }
            this.sync_orchestration_timers(cx);
            this.reveal_focused_tab(cx);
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
            let snap = this.orch_snapshot(cx);
            this.sync_continuous_animations(&snap, window, cx);
            cx.notify();
        });
        let _window_act_sub = cx.observe_window_activation(window, |this, window, cx| {
            this.window_active = window.is_window_active();
            this.sync_attention(window, cx);
            let snap = this.orch_snapshot(cx);
            this.sync_continuous_animations(&snap, window, cx);
            cx.notify();
        });
        let _attention_sub = cx.observe_in(&store, window, |this, _, window, cx| {
            this.sync_attention(window, cx);
        });
        let assistant_mascot = cx.new(|_| MascotView::new(32.0, theme));
        let orch_mascot = cx.new(|_| MascotView::new(36.0, theme));
        let orch_canvas = cx.new(|_| OrchCanvasView::new(theme));
        let orch_focus = OrchFocus::new(cx);
        let reduced_motion_focus = cx.focus_handle().tab_stop(true);
        set_kit_mode(theme, window, cx);
        let model_search = cx.new(|cx| InputState::new(window, cx).placeholder("Buscar modelo…"));
        let _search_sub = cx.subscribe(&model_search, |_, _, _: &InputEvent, cx| cx.notify());
        let browser_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("Digite um endereço ou arquivo"));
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
        let rename_tab_input = cx.new(|cx| InputState::new(window, cx).placeholder("Nome da aba…"));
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
                .placeholder("Mensagem do commit")
                .soft_wrap(true)
                .auto_grow(2, 6)
        });
        let commit_branch = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Nova branch (opcional, necessária para PR)")
        });
        let identity_name = cx.new(|cx| InputState::new(window, cx).placeholder("Seu nome"));
        let identity_email = cx.new(|cx| InputState::new(window, cx).placeholder("Seu e-mail"));
        let account_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("Apelido da conta (ex.: trabalho)"));
        let github_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://github.com/usuario/repositorio")
        });
        let memory_input = cx.new(|cx| InputState::new(window, cx).placeholder("Adicionar nota…"));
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
            cx.new(|cx| InputState::new(window, cx).placeholder("Editar nota…"));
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
        let file_search = cx.new(|cx| InputState::new(window, cx).placeholder("Filtrar arquivos…"));
        let _file_search_sub = cx.subscribe(&file_search, |_, _, _: &InputEvent, cx| cx.notify());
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
        let save_as_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Caminho do novo arquivo…"));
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
            InputState::new(window, cx).placeholder("Nome da worktree (ex.: feat/login)")
        });
        let palette_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Buscar comando, workspace, aba ou arquivo…")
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
        }
        Self {
            store,
            updater,
            theme_pref,
            theme,
            theme_bg: None,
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
            settings_section: SettingsSection::Appearance,
            settings_section_anim: 0,
            review_open,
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
            env_card_open: false,
            rail: false,
            diff_modal_open: false,
            diff_modal_closing: false,
            diff_modal_anim: 0,
            diff_modal_close_gen: 0,
            composers: HashMap::new(),
            shown_chats: Vec::new(),
            open_turn: None,
            open_config: None,
            browse_provider: None,
            browse_orchestrator: None,
            renaming_tab: None,
            tab_menu: None,
            commit_ws: None,
            commit_open: false,
            commit_message,
            commit_branch,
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
            expanded_agent_lists: HashSet::new(),
            orch_minimized: HashSet::new(),
            orch_closing: HashSet::new(),
            orch_timers: HashMap::new(),
            orch_dismiss_gen: HashMap::new(),
            orch_panel_for: None,
            review_auto_opened: false,
            orch_auto_dismissed: HashSet::new(),
            reduced_motion,
            window_visible,
            window_active,
            _window_vis_sub,
            assistant_mascot,
            orch_mascot,
            orch_canvas,
            continuous_anim_task: None,
            continuous_anim_start: Instant::now(),
            continuous_anim_ticks: 0,
            _window_act_sub,
            _attention_sub,
            floating_ok: !cfg!(test)
                && attention::floating_allowed(
                    std::env::consts::OS,
                    std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
                ),
            attention_open: false,
            attention_popup: None,
            attention_opening: false,
            alert_keys: HashSet::new(),
            alert_seen: HashSet::new(),
            orch_focus,
            reduced_motion_focus,
            #[cfg(test)]
            force_window_active: None,
            #[cfg(test)]
            shell_render_count: 0,
            #[cfg(test)]
            orch_snapshot_count: std::cell::Cell::new(0),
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
            tabs_scroll: ScrollHandle::new(),
            tabs_focus: None,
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
            bot_panel_open: false,
            bot_thread: None,
            bot_dock: Vec::new(),
            bookmarks_open: false,
            bot_panel: None,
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
                        )
                    });
                    (Theme::from_plugin(t), bg)
                })
        });
        let (theme, bg) = match plugin {
            Some((t, bg)) => (t, bg),
            None => (builtin_theme(self.theme_pref, window), None),
        };
        self.theme_bg = bg;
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
        let store = self.store.read(cx);
        let mut wanted = store.visible();
        if self.assistant_open
            && let Some(tid) = store.assistant_thread_id.clone()
        {
            wanted.push(tid);
        }
        let ids: Vec<String> = wanted
            .into_iter()
            .filter(|id| store.chats.contains_key(id) && !self.composers.contains_key(id))
            .collect();
        for id in ids {
            let input = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("Peça algo ao agente")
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
            shown.extend(store.assistant_thread_id.clone());
        }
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
                let input =
                    cx.new(|cx| InputState::new(window, cx).placeholder("Digite sua resposta…"));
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
            mention_candidates_unified(
                &query,
                &store.providers,
                &store.model_cache,
                agent_cmds,
                &store.skills,
            )
        };
        (!items.is_empty() || matches!(sigil, Some(b'$' | b'#'))).then_some((start, items))
    }

    /// Mantém sincronizadas as entidades isoladas de animação e pausa tudo fora de foco/invisível/modal.
    fn sync_orchestration_timers(&mut self, cx: &mut Context<Self>) {
        let (all_task_ids, has_new_working, active_tid) = {
            let store = self.store.read(cx);
            let all_ids: HashSet<String> = store
                .subagents
                .values()
                .flatten()
                .map(|s| s.task_id.clone())
                .collect();
            let active_tid = self.active_orch_thread_id(cx);
            let working_new = active_tid.as_deref().is_some_and(|tid| {
                store.visible_subagents(tid).iter().any(|s| {
                    s.status == flux_protocol::SubagentStatus::Working
                        && !self.orch_auto_dismissed.contains(&s.task_id)
                })
            });
            (all_ids, working_new, active_tid)
        };

        // Limpa dispensas de tarefas já removidas para evitar crescimento indefinido.
        self.orch_auto_dismissed
            .retain(|id| all_task_ids.contains(id));

        // Cancela qualquer fechamento/timer pendente quando surge novo trabalho na mesma conversa.
        if let Some(tid) = active_tid.as_deref()
            && has_new_working
        {
            self.orch_dismiss_gen
                .entry(tid.to_owned())
                .and_modify(|g| *g = g.wrapping_add(1))
                .or_insert(1);
            self.orch_timers.remove(tid);
            self.orch_closing.remove(tid);
        }

        // Mantém `Done` visível na sidebar direita (sem limpar em 3s).
        // Abre automaticamente apenas para `Working` ainda não dispensado e sem sobrescrever `review_open` salvo.
        let already_orch = self.current_right_panel_mode(cx) == RightPanelMode::Orch;
        if has_new_working && (!already_orch || !self.review_open || self.review_closing) {
            let place = self.review_place.dock_place();
            let covered_by_plugin = {
                let s = self.store.read(cx);
                s.dock_active
                    .get(&place)
                    .is_some_and(|aid| s.docked(place).iter().any(|b| &b.id == aid))
            };
            if !covered_by_plugin && !self.settings_open {
                self.ensure_orch_panel_visible(true, cx);
            }
        }
    }

    /// Abre/exibe a visão temporária de `Orquestração` com limpeza consistente de
    /// `dock_active`, `review_close_gen`, `review_open_gen` e watchers laterais,
    /// sem vazar `review_open` para `ui.json`.
    fn ensure_orch_panel_visible(&mut self, transient: bool, cx: &mut Context<Self>) {
        self.orch_panel_for = Some(self.current_orch_context(cx));
        self.right_panel_picker_for = None;
        self.browser_temp_for = None;
        let place = self.review_place.dock_place();
        self.store.update(cx, |s, _| {
            s.dock_active.remove(&place);
            s.set_browser_watching(false);
            s.sync_sidebar_terminal(false);
        });
        if !self.review_open || self.review_closing {
            if transient || !self.prefs.review_open {
                self.review_auto_opened = true;
            }
            self.review_open = true;
            self.review_opening = true;
            self.review_open_gen = self.review_open_gen.wrapping_add(1);
            let open_gen = self.review_open_gen;
            self.review_closing = false;
            self.review_close_gen = self.review_close_gen.wrapping_add(1);
            self.review_anim = self.review_anim.wrapping_add(1);
            self.review_animate = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(motion::DURATION_MS))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.review_open_gen == open_gen {
                        this.review_opening = false;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub(crate) fn current_orch_context(&self, cx: &App) -> OrchContext {
        if self.assistant_open {
            OrchContext::Assistant
        } else if let Some(pid) = self.store.read(cx).focused_project() {
            OrchContext::Project(pid)
        } else {
            OrchContext::NoProject
        }
    }

    fn clear_orch_override(&mut self, cx: &App) {
        if let Some(tid) = self.active_orch_thread_id(cx) {
            let store = self.store.read(cx);
            for sub in store.visible_subagents(&tid) {
                if sub.status == flux_protocol::SubagentStatus::Working {
                    self.orch_auto_dismissed.insert(sub.task_id);
                }
            }
        }
        self.orch_panel_for = None;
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
            || self.memory_open
            || self.vault_open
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

    pub(crate) fn review_allowed_for_current(&self, cx: &App) -> bool {
        !self.review_auto_opened
            || self.orch_panel_for.as_ref() == Some(&self.current_orch_context(cx))
    }

    fn login_terminal_active(&self, cx: &App) -> bool {
        self.settings_open
            && self.settings_section == SettingsSection::Providers
            && self.store.read(cx).login_terminal.is_some()
    }

    /// Campos cujas teclas não podem chegar ao PTY nem a `pending_questions`.
    fn text_input_focused(&self, window: &Window, cx: &App) -> bool {
        let focused =
            |input: &Entity<InputState>| input.read(cx).focus_handle(cx).is_focused(window);
        focused(&self.model_search)
            || focused(&self.rename_tab_input)
            || focused(&self.commit_branch)
            || focused(&self.identity_name)
            || focused(&self.identity_email)
            || self
                .commit_message
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || (self.settings_open && (focused(&self.account_input) || focused(&self.github_input)))
    }

    fn terminal_key_context_active(&self, window: &Window, cx: &App) -> bool {
        if self.has_modal_overlay_except_settings()
            || self.orch_focus.is_any_focused(window)
            || self.reduced_motion_focus.is_focused(window)
            || self.editor_input_focused(window, cx)
            || self.text_input_focused(window, cx)
        {
            return false;
        }
        if self.settings_open {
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

    fn sync_continuous_animations(
        &mut self,
        snap: &OrchSnapshot,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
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

        let orch_mounted = self.right_panel_visible_on_top(cx)
            && self.current_right_panel_mode(cx) == RightPanelMode::Orch;
        let orch_anim = base_anim && orch_mounted;
        let layout = OrchLayout::for_count(snap.subagents.len());
        let statuses: Vec<_> = snap.subagents.iter().map(|s| s.status).collect();
        let orch_canvas_anim =
            orch_anim && statuses.contains(&flux_protocol::SubagentStatus::Working);
        self.orch_mascot.update(cx, |m, cx| {
            m.sync(snap.mascot_mood(), 36.0, orch_anim, theme, cx);
        });
        self.orch_canvas.update(cx, |v, cx| {
            v.sync(layout, statuses, orch_canvas_anim, theme, cx);
        });

        let any_active = assistant_anim || orch_anim || orch_canvas_anim;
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
                                    shell.orch_mascot.update(cx, |m, cx| m.pause(cx));
                                    shell.orch_canvas.update(cx, |v, cx| v.pause(cx));
                                    shell.continuous_anim_task = None;
                                    return false;
                                }
                                if shell.assistant_open && !shell.settings_open {
                                    shell.assistant_mascot.update(cx, |m, cx| {
                                        m.tick(elapsed, cx);
                                    });
                                    ticked = true;
                                }
                                let orch_mounted = shell.right_panel_visible_on_top(cx)
                                    && shell.current_right_panel_mode(cx) == RightPanelMode::Orch;
                                if orch_mounted {
                                    shell.orch_mascot.update(cx, |m, cx| {
                                        m.tick(elapsed, cx);
                                    });
                                    shell.orch_canvas.update(cx, |v, cx| {
                                        v.tick(elapsed, cx);
                                    });
                                    ticked = true;
                                }
                                if ticked {
                                    shell.continuous_anim_ticks =
                                        shell.continuous_anim_ticks.wrapping_add(1);
                                } else {
                                    // Nunca deixar handle zumbi `Some` quando nenhuma view está montada.
                                    shell.assistant_mascot.update(cx, |m, cx| m.pause(cx));
                                    shell.orch_mascot.update(cx, |m, cx| m.pause(cx));
                                    shell.orch_canvas.update(cx, |v, cx| v.pause(cx));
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

    pub(crate) fn set_reduced_motion(&mut self, reduced: bool, cx: &mut Context<Self>) {
        self.reduced_motion = reduced;
        cx.set_reduce_motion(reduced);
        if reduced {
            self.continuous_anim_task = None;
            self.assistant_mascot.update(cx, |m, cx| m.pause(cx));
            self.orch_mascot.update(cx, |m, cx| m.pause(cx));
            self.orch_canvas.update(cx, |v, cx| v.pause(cx));
        }
        self.prefs.reduced_motion = Some(reduced);
        self.prefs.save();
        cx.notify();
    }

    fn active_orch_thread_id(&self, cx: &App) -> Option<String> {
        let store = self.store.read(cx);
        if self.assistant_open {
            store
                .assistant_thread_id
                .clone()
                .filter(|id| store.threads.iter().any(|t| &t.id == id))
        } else {
            store
                .focused
                .clone()
                .filter(|id| store.threads.iter().any(|t| &t.id == id))
        }
    }

    pub(crate) fn orch_snapshot(&self, cx: &App) -> OrchSnapshot {
        #[cfg(test)]
        self.orch_snapshot_count
            .set(self.orch_snapshot_count.get().wrapping_add(1));
        let store = self.store.read(cx);
        let tid = self.active_orch_thread_id(cx);
        let thread = tid
            .as_deref()
            .and_then(|id| store.threads.iter().find(|t| t.id == id));
        let subs = tid
            .as_deref()
            .map(|id| store.visible_subagents(id))
            .unwrap_or_default();
        let spec = tid
            .as_deref()
            .and_then(|id| store.thread_orchestrators.get(id))
            .and_then(|oid| store.orchestrators.iter().find(|o| &o.id == oid));
        let openable: Vec<String> = store.threads.iter().map(|t| t.id.clone()).collect();

        let thread_has_pending = |id: &str| {
            store.pending_questions.contains_key(id)
                || store
                    .pending_vault_approvals
                    .get(id)
                    .is_some_and(|v| !v.is_empty())
                || store
                    .pending_credentials
                    .get(id)
                    .is_some_and(|v| !v.is_empty())
                || store
                    .pending_worktrees
                    .get(id)
                    .is_some_and(|v| !v.is_empty())
                || store.chats.get(id).is_some_and(|c| {
                    c.turns.iter().any(|turn| {
                        turn.items.iter().any(|it| {
                            matches!(it, crate::state::Item::Permission { allowed: None, .. })
                        })
                    })
                })
        };
        let parent_has_pending_approval = tid.as_deref().is_some_and(thread_has_pending);

        // Indicador multipane: outras threads visíveis (ou assistente global) com execução ativa/erro.
        let mut others = Vec::new();
        let mut seen = HashSet::new();
        if let Some(active) = tid.as_deref() {
            seen.insert(active.to_owned());
        }
        for candidate in store
            .visible()
            .into_iter()
            .chain(store.assistant_thread_id.clone())
            .chain(store.bot_threads.iter().map(|bot| bot.id.clone()))
        {
            if !seen.insert(candidate.clone()) {
                continue;
            }
            let csubs = store.visible_subagents(&candidate);
            let is_assistant = store.assistant_thread_id.as_deref() == Some(candidate.as_str());
            let is_bot = is_assistant || store.bot_threads.iter().any(|bot| bot.id == candidate);
            if csubs.is_empty() && !is_bot {
                continue;
            }
            let p = orch_phase(&csubs);
            let cthread = store.threads.iter().find(|t| t.id == candidate);
            let tone =
                if p == OrchPhase::Error || cthread.is_some_and(|t| t.state == AgentState::Error) {
                    crate::blocks::orchestration::OrchDotTone::Error
                } else if thread_has_pending(&candidate)
                    || cthread.is_some_and(|t| {
                        matches!(
                            t.state,
                            AgentState::WaitingApproval | AgentState::WaitingInput
                        )
                    })
                {
                    crate::blocks::orchestration::OrchDotTone::Attention
                } else if p == OrchPhase::Running
                    || ((is_bot || p == OrchPhase::Done)
                        && cthread.is_some_and(|t| t.state == AgentState::Working))
                {
                    crate::blocks::orchestration::OrchDotTone::Active
                } else {
                    crate::blocks::orchestration::OrchDotTone::None
                };
            let eff_phase = match tone {
                crate::blocks::orchestration::OrchDotTone::Error => OrchPhase::Error,
                crate::blocks::orchestration::OrchDotTone::Active => OrchPhase::Running,
                _ => p,
            };
            if matches!(
                tone,
                crate::blocks::orchestration::OrchDotTone::Error
                    | crate::blocks::orchestration::OrchDotTone::Attention
                    | crate::blocks::orchestration::OrchDotTone::Active
            ) {
                let mut label = if is_assistant {
                    "Flux Bot".to_owned()
                } else {
                    cthread
                        .map(|t| t.title.clone())
                        .unwrap_or_else(|| candidate.clone())
                };
                if is_bot {
                    let mut projects: Vec<_> = csubs
                        .iter()
                        .filter_map(|sub| sub.project_id.as_deref())
                        .filter_map(|id| store.projects.iter().find(|project| project.id == id))
                        .map(|project| format!("#{}", project.name))
                        .collect();
                    if projects.is_empty()
                        && !is_assistant
                        && let Some(project) = cthread
                            .and_then(|thread| {
                                store
                                    .workspaces
                                    .iter()
                                    .find(|ws| ws.id == thread.workspace_id)
                            })
                            .and_then(|ws| {
                                store
                                    .projects
                                    .iter()
                                    .find(|project| project.id == ws.project_id)
                            })
                    {
                        projects.push(format!("#{}", project.name));
                    }
                    projects.sort();
                    projects.dedup();
                    if !projects.is_empty() {
                        label.push_str(" · ");
                        label.push_str(&projects.join(", "));
                    }
                }
                others.push(OtherOrchSummary {
                    thread_id: candidate,
                    label,
                    phase: eff_phase,
                    tone,
                });
            }
        }
        let mut snapshot = OrchSnapshot::build_with_attention(
            thread,
            parent_has_pending_approval,
            spec,
            &subs,
            openable,
            others,
        );
        if let Some(thread) = thread {
            if store.assistant_thread_id.as_deref() == Some(&thread.id) {
                snapshot.title = "Orquestração · Flux Bot".into();
            } else if store.bot_threads.iter().any(|bot| bot.id == thread.id) {
                snapshot.title = format!("Orquestração · {}", thread.title);
            }
        }
        snapshot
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

    pub(crate) fn open_orch_panel(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(cx);
        self.ensure_orch_panel_visible(true, cx);
        cx.notify();
    }

    pub(crate) fn open_linked_thread(
        &mut self,
        thread_id: &str,
        keep_orch_panel: bool,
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
        if is_assistant {
            self.close_settings(cx);
            self.bot_panel_open = false;
            self.assistant_open = true;
        } else if self.store.read(cx).is_bot_thread(thread_id) {
            // O painel do bot abre onde o usuário está, sem trocar de projeto.
            self.close_settings(cx);
            self.open_bot_chat(Some(thread_id.to_owned()), cx);
        } else {
            self.close_settings(cx);
            self.assistant_open = false;
            self.store.update(cx, |s, cx| match subagent {
                Some(task_id) if !exists => s.open_subagent(&task_id),
                _ => s.open_followup_history(thread_id, cx),
            });
        }
        if keep_orch_panel {
            self.ensure_orch_panel_visible(true, cx);
        }
        cx.notify();
    }

    pub(crate) fn close_orchestration_ids(
        &mut self,
        thread_id: &str,
        ids: &[String],
        cx: &mut Context<Self>,
    ) {
        let thread = thread_id.to_owned();
        self.orch_dismiss_gen
            .entry(thread.clone())
            .and_modify(|g| *g = g.wrapping_add(1))
            .or_insert(1);
        self.orch_closing.remove(&thread);
        self.store
            .update(cx, |s, cx| s.dismiss_subagent_ids(ids, cx));
        cx.notify();
    }

    #[allow(dead_code)]
    pub(crate) fn close_orchestration(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .store
            .read(cx)
            .visible_subagents(thread_id)
            .into_iter()
            .map(|s| s.task_id)
            .collect();
        self.close_orchestration_ids(thread_id, &ids, cx);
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

    pub(crate) fn send(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.composers.get_mut(id) else {
            return;
        };
        let text = composer.input.read(cx).value();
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
            prompt: Some("Anexar imagens ou arquivos".into()),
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
        let target_thread = if self.assistant_open {
            self.store.read(cx).assistant_thread_id.clone()
        } else {
            self.store.read(cx).focused.clone()
        };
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
                first_error = Some(format!(
                    "Limite de {} anexos por mensagem atingido.",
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
            title: "Excluir conversa?",
            detail: "O histórico e os checkpoints desta conversa serão apagados. Os arquivos do projeto não mudam.",
            confirm_label: "Excluir",
            destructive: true,
            action: ConfirmAction::DeleteThread(id),
        });
        cx.notify();
    }

    pub(crate) fn ask_restart_assistant(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.store.read(cx).assistant_thread_id.clone() else {
            return;
        };
        self.confirm_anim += 1;
        self.confirm = Some(ConfirmModal {
            title: "Começar uma conversa nova?",
            detail: "O histórico atual do Flux Bot será apagado. Bots, memórias e arquivos não mudam.",
            confirm_label: "Começar de novo",
            destructive: true,
            action: ConfirmAction::RestartAssistant(id),
        });
        cx.notify();
    }

    pub(crate) fn ask_revert(&mut self, thread_id: String, turn: u32, cx: &mut Context<Self>) {
        self.confirm_anim += 1;
        self.confirm = Some(ConfirmModal {
            title: "Voltar para antes desta mensagem?",
            detail: "Os arquivos do workspace voltarão ao estado anterior. Um checkpoint de segurança é criado antes.",
            confirm_label: "Voltar",
            destructive: false,
            action: ConfirmAction::Revert { thread_id, turn },
        });
        cx.notify();
    }

    /// Rola a barra até a aba que acabou de receber o foco.
    fn reveal_focused_tab(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        if store.focused == self.tabs_focus {
            return;
        }
        let tabs = store.tabs();
        let Some(ix) = tabs
            .iter()
            .position(|t| Some(&t.id) == store.focused.as_ref())
        else {
            return;
        };
        self.tabs_focus = store.focused.clone();
        self.tabs_scroll.scroll_to_item(ix);
    }

    pub(crate) fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.vault_open = false;
        self.vault_clear_pending = true;
        self.settings_open = true;
        self.settings_anim = self.settings_anim.wrapping_add(1);
        self.store.update(cx, |s, _| {
            s.github_page_open = self.settings_section == SettingsSection::Plugins;
            s.plugin_reload();
            s.load_reserve();
        });
        if self.settings_section == SettingsSection::Plugins {
            self.store.update(cx, |s, _| s.github_check());
        }
        cx.notify();
    }

    pub(crate) fn open_updates(&mut self, cx: &mut Context<Self>) {
        self.updater.update(cx, |u, cx| {
            u.notice = false;
            cx.notify();
        });
        self.open_settings(cx);
        self.set_settings_section(SettingsSection::Updates, cx);
    }

    /// Fecha o app; o processo de reinício abre a versão recém-instalada.
    pub(crate) fn restart_for_update(&mut self, cx: &mut Context<Self>) {
        if self.store.read(cx).has_unsaved_drafts() {
            return;
        }
        match crate::update::spawn_relaunch() {
            Ok(()) => cx.quit(),
            Err(error) => self.updater.update(cx, |u, cx| {
                u.task = crate::update::Task::Failed(format!(
                    "Não foi possível reiniciar ({error}). Feche e abra o Flux."
                ));
                cx.notify();
            }),
        }
    }

    /// Fecha na hora: uma animação de saída atrasaria a volta ao chat.
    pub(crate) fn close_settings(&mut self, cx: &mut Context<Self>) {
        if !self.settings_open {
            return;
        }
        self.settings_open = false;
        self.store.update(cx, |s, cx| {
            s.github_page_open = false;
            s.close_login_terminal(cx);
        });
        cx.notify();
    }

    pub(crate) fn open_usage(&mut self, cx: &mut Context<Self>) {
        self.usage_open = true;
        self.usage_closing = false;
        self.usage_close_gen = self.usage_close_gen.wrapping_add(1);
        self.usage_anim = self.usage_anim.wrapping_add(1);
        self.usage_closed_at = None;
        self.store.update(cx, |s, cx| s.refresh_usage(false, cx));
        cx.notify();
    }

    pub(crate) fn close_usage(&mut self, cx: &mut Context<Self>) {
        if !self.usage_open || self.usage_closing {
            return;
        }
        self.usage_closing = true;
        self.usage_anim = self.usage_anim.wrapping_add(1);
        self.usage_close_gen = self.usage_close_gen.wrapping_add(1);
        self.usage_closed_at = Some(Instant::now());
        let close_gen = self.usage_close_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::CLOSE_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.usage_close_gen == close_gen {
                    this.usage_open = false;
                    this.usage_closing = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn open_new_menu(&mut self, cx: &mut Context<Self>) {
        self.new_open = true;
        self.new_closing = false;
        self.new_close_gen = self.new_close_gen.wrapping_add(1);
        self.new_cli_step = false;
        self.new_anim = self.new_anim.wrapping_add(1);
        self.new_closed_at = None;
        cx.notify();
    }

    pub(crate) fn close_new_menu(&mut self, cx: &mut Context<Self>) {
        if !self.new_open || self.new_closing {
            return;
        }
        self.new_closing = true;
        self.new_anim = self.new_anim.wrapping_add(1);
        self.new_close_gen = self.new_close_gen.wrapping_add(1);
        self.new_closed_at = Some(Instant::now());
        let close_gen = self.new_close_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::DURATION_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.new_close_gen == close_gen {
                    this.new_open = false;
                    this.new_closing = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn toggle_diff_card_minimized(&mut self, cx: &mut Context<Self>) {
        if self.rail && self.bot_panel_open {
            // Só um card expandido por vez: abrir as alterações minimiza o bot.
            self.bot_panel_open = false;
            self.prefs.diff_card_open = true;
        } else {
            self.prefs.diff_card_open = !self.prefs.diff_card_open;
        }
        self.prefs.save();
        if self.prefs.diff_card_open {
            self.diff_card_anim = self.diff_card_anim.wrapping_add(1);
        }
        cx.notify();
    }

    pub(crate) fn toggle_env_card(&mut self, cx: &mut Context<Self>) {
        self.env_card_open = !self.env_card_open;
        if self.env_card_open {
            self.store.update(cx, |s, _| {
                if let Some(project) = s.focused_project() {
                    s.refresh_branches(project);
                }
            });
        }
        cx.notify();
    }

    pub(crate) fn open_branch(
        &mut self,
        project_id: String,
        branch: String,
        cx: &mut Context<Self>,
    ) {
        self.env_card_open = false;
        self.store
            .update(cx, |s, _| s.open_branch(project_id, branch));
        cx.notify();
    }

    /// Vai para outro local do projeto (principal ou worktree).
    pub(crate) fn open_place(&mut self, id: String, cx: &mut Context<Self>) {
        self.env_card_open = false;
        self.store
            .update(cx, |s, cx| s.select_workspace(Some(id), cx));
        cx.notify();
    }

    pub(crate) fn open_diff_modal(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        self.diff_modal_open = true;
        self.diff_modal_closing = false;
        self.diff_modal_close_gen = self.diff_modal_close_gen.wrapping_add(1);
        self.diff_modal_anim = self.diff_modal_anim.wrapping_add(1);
        self.store.update(cx, |s, _| {
            s.refresh_review();
            if path.is_some() {
                s.select_diff_file(path);
            }
        });
        cx.notify();
    }

    pub(crate) fn close_diff_modal(&mut self, cx: &mut Context<Self>) {
        if !self.diff_modal_open || self.diff_modal_closing {
            return;
        }
        self.diff_modal_closing = true;
        self.store.update(cx, |s, _| s.select_diff_file(None));
        self.diff_modal_anim = self.diff_modal_anim.wrapping_add(1);
        self.diff_modal_close_gen = self.diff_modal_close_gen.wrapping_add(1);
        let close_gen = self.diff_modal_close_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::DURATION_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.diff_modal_close_gen == close_gen {
                    this.diff_modal_open = false;
                    this.diff_modal_closing = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn open_review(&mut self, cx: &mut Context<Self>) {
        self.review_auto_opened = false;
        self.review_open = true;
        self.review_opening = true;
        self.review_open_gen = self.review_open_gen.wrapping_add(1);
        let open_gen = self.review_open_gen;
        self.review_closing = false;
        self.review_close_gen = self.review_close_gen.wrapping_add(1);
        self.review_anim = self.review_anim.wrapping_add(1);
        self.review_animate = true;
        let is_browser = self.current_right_panel_mode(cx) == RightPanelMode::Browser;
        let settings_open = self.settings_open;
        self.store.update(cx, |s, _| {
            if is_browser && !settings_open {
                s.browser.dismissed = false;
                s.set_browser_watching(true);
            }
            s.refresh_review();
        });
        self.persist_prefs(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::DURATION_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.review_open_gen == open_gen {
                    this.review_opening = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn close_review(&mut self, cx: &mut Context<Self>) {
        if !self.review_open || self.review_closing {
            return;
        }
        self.clear_orch_override(cx);
        self.review_auto_opened = false;
        let was_browser = self.current_right_panel_mode(cx) == RightPanelMode::Browser;
        self.right_panel_picker_for = None;
        self.browser_temp_for = None;
        self.review_opening = false;
        self.review_open_gen = self.review_open_gen.wrapping_add(1);
        self.review_closing = true;
        self.review_anim = self.review_anim.wrapping_add(1);
        self.review_animate = true;
        self.review_close_gen = self.review_close_gen.wrapping_add(1);
        let close_gen = self.review_close_gen;
        self.store.update(cx, |s, _| {
            if was_browser {
                s.browser.dismissed = true;
            }
            s.set_browser_watching(false);
            s.sync_sidebar_terminal(false);
        });
        self.prefs.review_open = false;
        self.prefs.save();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::DURATION_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.review_close_gen == close_gen {
                    this.review_open = false;
                    this.review_closing = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn set_settings_section(
        &mut self,
        section: SettingsSection,
        cx: &mut Context<Self>,
    ) {
        if self.settings_section != section {
            self.settings_section = section;
            self.settings_section_anim += 1;
            self.store.update(cx, |s, _| {
                s.github_page_open = section == SettingsSection::Plugins
            });
            if section == SettingsSection::Plugins {
                self.store.update(cx, |s, _| {
                    s.plugin_reload();
                    s.github_check();
                });
            }
            cx.notify();
        }
    }

    pub(super) fn persist_prefs(&mut self, cx: &Context<Self>) {
        let store = self.store.read(cx);
        self.prefs.collapsed = self.collapsed;
        self.prefs.sidebar_width = Some(self.sidebar_width);
        if !self.review_auto_opened {
            self.prefs.review_open = self.review_open && !self.review_closing;
        }
        self.prefs.review_width = Some(self.review_width);
        self.prefs.review_place = Some(self.review_place.as_str().into());
        self.prefs.review_height = Some(self.review_height);
        self.prefs.sidebar_side = Some(self.sidebar_side.as_str().into());
        self.prefs.tabbar_edge = Some(self.tabbar_edge.as_str().into());
        self.prefs.split = store.pane_count > 1;
        self.prefs.pane_count = store.pane_count;
        self.prefs.pane_slots = store.pane_slots.clone();
        self.prefs.places = store.places.clone();
        self.prefs.open_blocks = store.open_blocks.clone();
        self.prefs.workspace = store.workspace.clone();
        self.prefs.active = store
            .active
            .clone()
            .or_else(|| store.preferred_active.clone());
        self.prefs.active_orchestrator = store.preferred_orchestrator.clone();
        self.prefs.thread_orchestrators = store.thread_orchestrators.clone().into_iter().collect();
        self.prefs.right_panel_modes = self.right_panel_modes.clone();
        self.prefs.sidebar_terminals = store.sidebar_terminals.clone();
        self.prefs.assistant_thread_id = store.assistant_thread_id.clone();
        self.prefs.memory_context_opt_in = store.memory_enabled;
        self.prefs.save();
    }

    pub(crate) fn open_conflict_in_editor(
        &mut self,
        ws_id: String,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.assistant_open = false;
        self.memory_open = false;
        self.vault_open = false;
        self.vault_form.clear_secret(window, cx);
        self.store.update(cx, |s, cx| {
            s.select_workspace(Some(ws_id), cx);
            s.open_file(path);
        });
        self.set_right_panel_mode(RightPanelMode::Files, window, cx);
        if !self.review_open {
            self.toggle_review(cx);
        }
        cx.notify();
    }

    pub(crate) fn submit_new_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.memory_input.read(cx).value().to_string();
        if content.trim().is_empty() {
            return;
        }
        let project_id = match self.memory_scope {
            MemoryScope::Global => None,
            MemoryScope::Project => self.store.read(cx).focused_project(),
        };
        if self.memory_scope == MemoryScope::Project && project_id.is_none() {
            return;
        }
        let scope = self.memory_scope;
        self.store.update(cx, |s, _| {
            s.create_memory(scope, project_id, content, true);
        });
        self.memory_input.update(cx, |inp, cx| {
            inp.set_value("", window, cx);
        });
        cx.notify();
    }

    pub(crate) fn submit_new_vault_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.vault_form.name.read(cx).value().trim().to_owned();
        let destination = self
            .vault_form
            .destination
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let command_raw = self.vault_form.command.read(cx).value().to_string();
        let field_name = self
            .vault_form
            .field_name
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let mut field_value = self.vault_form.field_value.read(cx).value().to_string();
        self.vault_form.clear_secret(window, cx);

        if name.is_empty()
            || destination.is_empty()
            || field_name.is_empty()
            || field_value.is_empty()
        {
            crate::blocks::credentials::zeroize_string(&mut field_value);
            self.vault_form.local_error =
                Some("Preencha nome, destino, nome do campo e valor secreto.".into());
            cx.notify();
            return;
        }
        let command = match vault::parse_command_argv(&command_raw) {
            Ok(cmd) => cmd,
            Err(err) => {
                crate::blocks::credentials::zeroize_string(&mut field_value);
                self.vault_form.local_error = Some(err);
                cx.notify();
                return;
            }
        };
        let scope = self.vault_form.scope;
        let project_id = if scope == MemoryScope::Project {
            let pid = self.store.read(cx).focused_project();
            if pid.is_none() {
                crate::blocks::credentials::zeroize_string(&mut field_value);
                self.vault_form.local_error =
                    Some("Selecione um projeto antes de cadastrar no escopo Projeto.".into());
                cx.notify();
                return;
            }
            pid
        } else {
            None
        };
        let providers = self.vault_form.providers.clone();
        let policy = self.vault_form.policy;
        if providers.is_empty() {
            crate::blocks::credentials::zeroize_string(&mut field_value);
            self.vault_form.local_error = Some("Selecione ao menos um provedor permitido.".into());
            cx.notify();
            return;
        }
        self.vault_form.reset_after_submit(window, cx);
        self.store.update(cx, |s, _| {
            s.create_vault_entry(
                name,
                scope,
                project_id,
                providers,
                destination,
                command,
                field_name,
                field_value,
                policy,
            );
        });
        cx.notify();
    }

    fn assistant_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let (
            project_count,
            memory_enabled,
            memory_count,
            memories,
            memory_error,
            vault_entries,
            vault_audit,
            vault_status,
            vault_error,
            projects,
            providers_all,
            connected,
            ui_privileged,
            active_project,
            assistant_tid,
            has_workspaces,
        ) = {
            let s = self.store.read(cx);
            let active_proj = s
                .focused_project()
                .and_then(|pid| s.projects.iter().find(|p| p.id == pid).cloned());
            let tid = s
                .assistant_thread_id
                .clone()
                .filter(|id| s.threads.iter().any(|t| &t.id == id));
            (
                s.projects.len(),
                s.memory_enabled,
                s.memories.len(),
                s.memories.clone(),
                s.memory_error.clone(),
                s.vault_entries.clone(),
                s.vault_audit.clone(),
                s.vault_status.clone(),
                s.vault_error.clone(),
                s.projects.clone(),
                s.providers.clone(),
                s.connected,
                s.ui_privileged,
                active_proj,
                tid,
                !s.workspaces.is_empty(),
            )
        };

        let header = assistant::assistant_header(
            project_count,
            self.current_assistant_mood(cx),
            &self.assistant_mascot,
            self.memory_open,
            self.vault_open,
            memory_enabled,
            connected,
            ui_privileged,
            memory_count,
            vault_entries.len(),
            theme,
            cx,
        );
        let tasks_snap = assistant::AssistantTasksSnapshot::from_store(self.store.read(cx));
        let tasks = assistant::attention_and_tasks_section(
            tasks_snap,
            self.assistant_tasks_open,
            theme,
            cx,
        );

        let body: AnyElement = match assistant_tid {
            Some(tid) => {
                let store = self.store.read(cx);
                let state = store.chats.get(&tid);
                let thread = store.threads.iter().find(|t| t.id == tid);
                match (state, thread, self.composers.get(&tid)) {
                    (Some(state), Some(thread), Some(composer)) => {
                        let (state, thread, providers, orchestrators, active_orch, model_cache, skills) = (
                            state.clone(),
                            thread.clone(),
                            store.providers.clone(),
                            store.orchestrators.clone(),
                            store.thread_orchestrators.get(&tid).cloned(),
                            store.model_cache.clone(),
                            store.skills.clone(),
                        );
                        let pending_q_owned = store.pending_questions.get(&tid).cloned();
                        let answered_q_owned = store
                            .answered_questions
                            .get(&tid)
                            .cloned()
                            .unwrap_or_default();
                        let answered_times_owned = store.answered_question_times.clone();
                        let pending_cred_owned = store
                            .pending_credentials
                            .get(&tid)
                            .and_then(|list| list.first())
                            .cloned();
                        let resolved_creds_owned = store
                            .resolved_credentials
                            .get(&tid)
                            .cloned()
                            .unwrap_or_default();
                        let pending_wt_owned = store
                            .pending_worktrees
                            .get(&tid)
                            .and_then(|list| list.first())
                            .cloned();
                        let queued_owned = store
                            .queued_prompts
                            .get(&tid)
                            .cloned()
                            .unwrap_or_default();
                        let followups_owned = store
                            .followups
                            .get(&tid)
                            .cloned()
                            .unwrap_or_default();
                        let subagents = store.subagents.get(&tid).cloned().unwrap_or_default();
                        let pending_q = pending_q_owned
                            .as_ref()
                            .and_then(|req| self.question_drafts.get(&tid).map(|d| (req, d)));
                        let pending_cred = pending_cred_owned.as_ref().and_then(|req| {
                            let ready = store.has_credential_token(&req.request_id);
                            self.credential_drafts
                                .get(&req.request_id)
                                .map(|d| (req, d, ready))
                        });
                        let pending_vault_owned = store
                            .pending_vault_approvals
                            .get(&tid)
                            .and_then(|list| list.first())
                            .cloned();
                        let pending_vault = pending_vault_owned
                            .as_ref()
                            .map(|req| (req, store.has_vault_token(&req.request_id)));
                        let animate_last_turn = self
                            .last_sent_turn
                            .as_ref()
                            .filter(|(id, _)| id == &tid)
                            .map(|(_, idx)| *idx);
                        let draft_atts: Vec<flux_protocol::ChatAttachment> = self
                            .draft_attachments
                            .get(&tid)
                            .cloned()
                            .unwrap_or_default();
                        chat(
                            &state,
                            &thread,
                            &providers,
                            &orchestrators,
                            active_orch.as_deref(),
                            &model_cache,
                            &skills,
                            composer,
                            &self.store,
                            self.open_turn.as_ref(),
                            self.open_config.as_ref(),
                            self.browse_provider.as_deref(),
                            self.browse_orchestrator.as_deref(),
                            self.config_anim,
                            &self.model_search,
                            &self.open_thoughts,
                            &self.open_activities,
                            self.drag.is_some(),
                            self.mention_idx,
                            self.mention_anim,
                            &self.mention_scroll,
                            self.mention_dismissed.as_deref(),
                            animate_last_turn,
                            pending_q,
                            &answered_q_owned,
                            &answered_times_owned,
                            pending_cred,
                            pending_vault,
                            &resolved_creds_owned,
                            pending_wt_owned.as_ref(),
                            ui_privileged,
                            connected,
                            &queued_owned,
                            &followups_owned,
                            &subagents,
                            self.expanded_agent_lists.contains(&tid),
                            self.orch_minimized.contains(&tid),
                            self.orch_closing.contains(&tid),
                            false,
                            None,
                            None,
                            &draft_atts,
                            &self.font_family,
                            self.font_size,
                            theme,
                            cx,
                        )
                        .into_any_element()
                    }
                    _ => div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.5))
                        .text_color(rgb(theme.mut_))
                        .child("Carregando conversa…")
                        .into_any_element(),
                }
            }
            None => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .px_6()
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.fg))
                        .child("Assistente global opcional"),
                )
                .child(
                    div()
                        .max_w(px(420.))
                        .text_center()
                        .text_size(px(12.))
                        .text_color(rgb(theme.mut_))
                        .child(if has_workspaces {
                            "Reutiliza o motor ACP e seus perfis de orquestração. Use # para mencionar projetos adicionados e Memória para notas confirmadas."
                        } else {
                            "Adicione pelo menos um projeto na barra lateral para iniciar uma conversa com o assistente global."
                        }),
                )
                .when(has_workspaces, |el| {
                    el.child(
                        div()
                            .id("flux-start-assistant")
                            .px_4()
                            .py_2()
                            .rounded(px(8.))
                            .bg(rgb(theme.acc))
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if theme.dark { 0x05070c } else { 0xffffff }))
                            .cursor_pointer()
                            .hover(|h| h.opacity(0.9))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| s.start_assistant_thread(cx));
                            }))
                            .child("Iniciar conversa"),
                    )
                })
                .into_any_element(),
        };

        let popover = self.memory_open.then(|| {
            assistant::memory_popover(
                &memories,
                memory_error.as_deref(),
                connected,
                ui_privileged,
                memory_enabled,
                self.memory_scope,
                active_project.as_ref(),
                &self.memory_input,
                self.memory_edit_id.as_deref(),
                &self.memory_edit_input,
                theme,
                cx,
            )
        });
        let vault_pop = self.vault_open.then(|| {
            vault::vault_popover(
                &self.vault_form,
                &vault_entries,
                &vault_audit,
                &vault_status,
                vault_error.as_deref(),
                connected,
                ui_privileged,
                active_project.as_ref(),
                &projects,
                &providers_all,
                theme,
                cx,
            )
        });

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(theme.focus))
            .bg(rgb(theme.pane))
            .overflow_hidden()
            .child(header)
            .children(tasks)
            .child(div().flex().flex_col().flex_1().min_h_0().child(body))
            .children(popover)
            .children(vault_pop)
            .into_any_element()
    }

    pub(super) fn current_right_panel_mode(&self, cx: &App) -> RightPanelMode {
        if self.orch_panel_for.as_ref() == Some(&self.current_orch_context(cx)) {
            return RightPanelMode::Orch;
        }
        let project_id = self.store.read(cx).focused_project();
        resolve_mode(
            &self.right_panel_modes,
            project_id.as_deref(),
            self.right_panel_picker_for.as_deref(),
            self.browser_temp_for.as_deref(),
            self.fallback_right_mode,
        )
    }

    pub(super) fn right_panel_visible_on_top(&self, cx: &App) -> bool {
        if !self.review_open
            || self.review_closing
            || self.settings_open
            || !self.review_allowed_for_current(cx)
        {
            return false;
        }
        let place = self.review_place.dock_place();
        let store = self.store.read(cx);
        match store.dock_active.get(&place) {
            None => true,
            Some(active_id) => !store.docked(place).iter().any(|b| &b.id == active_id),
        }
    }

    pub(crate) fn open_chat_link(&mut self, target: &str, cx: &mut Context<Self>) {
        let path = std::path::Path::new(target);
        let url = if path.is_absolute() {
            url::Url::from_file_path(path).ok()
        } else {
            url::Url::parse(target).ok()
        };
        let Some(url) = url else { return };
        if let Some(path) = attachments::local_image_path(url.as_str())
            && let Ok(mut attachment) = attachments::from_file_path(&path, &[])
        {
            if let Some(name) = path.file_name() {
                attachment.label = name.to_string_lossy().into_owned();
            }
            self.preview_attachment = Some(attachment);
            cx.notify();
            return;
        }

        let store = self.store.read(cx);
        if store.connected
            && store.browser_live()
            && matches!(url.scheme(), "http" | "https" | "file")
        {
            self.bot_panel_open = false;
            self.store.update(cx, |store, cx| {
                store.open_browser_temp();
                store.browser_navigate("open", url.as_str());
                cx.notify();
            });
        } else {
            cx.open_url(url.as_str());
        }
    }

    pub(super) fn set_right_panel_mode(
        &mut self,
        mode: RightPanelMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if mode == RightPanelMode::Orch {
            self.open_orch_panel(window, cx);
            return;
        }
        self.clear_orch_override(cx);
        self.review_auto_opened = false;
        let project_id = self.store.read(cx).focused_project();
        match mode {
            RightPanelMode::Orch => {}
            RightPanelMode::Picker => {
                self.browser_temp_for = None;
                if let Some(pid) = project_id {
                    self.right_panel_picker_for = Some(pid);
                } else {
                    self.fallback_right_mode = RightPanelMode::Picker;
                }
                self.store.update(cx, |s, _| {
                    s.set_browser_watching(false);
                    s.sync_sidebar_terminal(false);
                });
                window.focus(&self.right_panel_focus.pick_files, cx);
            }
            RightPanelMode::Files | RightPanelMode::Browser | RightPanelMode::Terminal => {
                self.right_panel_picker_for = None;
                self.browser_temp_for = None;
                if let Some(pid) = project_id {
                    self.right_panel_modes.insert(pid, mode.as_str().into());
                } else {
                    self.fallback_right_mode = mode;
                }
                self.persist_prefs(cx);
                match mode {
                    RightPanelMode::Files => {
                        let has_editable = self.store.read(cx).has_editable_file();
                        self.store.update(cx, |s, _| {
                            s.set_browser_watching(false);
                            s.sync_sidebar_terminal(false);
                            s.ensure_files();
                        });
                        if has_editable {
                            let fh = self.file_editor.read(cx).focus_handle(cx);
                            window.focus(&fh, cx);
                        } else {
                            let fh = self.file_search.read(cx).focus_handle(cx);
                            window.focus(&fh, cx);
                        }
                    }
                    RightPanelMode::Browser => {
                        let (live, url_empty) = self.store.update(cx, |s, _| {
                            s.sync_sidebar_terminal(false);
                            s.browser.dismissed = false;
                            let live = s.browser_live();
                            if live {
                                s.open_browser();
                                s.browser.panel_requested = false;
                            }
                            (live, s.browser.url.trim().is_empty())
                        });
                        if live {
                            if url_empty {
                                let fh = self.browser_url.read(cx).focus_handle(cx);
                                window.focus(&fh, cx);
                            } else {
                                window.focus(&self.browser_focus, cx);
                            }
                        } else {
                            window.focus(&self.right_panel_focus.br_settings, cx);
                        }
                    }
                    RightPanelMode::Terminal => {
                        self.store.update(cx, |s, _| {
                            s.set_browser_watching(false);
                            s.sync_sidebar_terminal(true);
                        });
                        window.focus(&self.sidebar_terminal_focus, cx);
                    }
                    RightPanelMode::Picker | RightPanelMode::Orch => {}
                }
            }
        }
        cx.notify();
    }

    pub(super) fn restart_sidebar_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = self.store.read(cx).focused_workspace();
        if let Some(ws_id) = ws {
            self.store
                .update(cx, |s, _| s.restart_sidebar_terminal(&ws_id));
            window.focus(&self.sidebar_terminal_focus, cx);
            cx.notify();
        }
    }

    fn sync_right_panel_state(
        &mut self,
        orch_snap: &OrchSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (panel_req, temp_req, close_req) = self.store.update(cx, |s, _| {
            let p = s.browser.panel_requested;
            s.browser.panel_requested = false;
            let t = s.browser.temp_requested;
            s.browser.temp_requested = false;
            let c = s.browser.close_requested;
            s.browser.close_requested = false;
            (p, t, c)
        });
        if panel_req {
            self.clear_orch_override(cx);
            self.review_auto_opened = false;
            self.right_panel_picker_for = None;
            self.browser_temp_for = None;
            if let Some(pid) = self.store.read(cx).focused_project() {
                self.right_panel_modes
                    .insert(pid, RightPanelMode::Browser.as_str().into());
            } else {
                self.fallback_right_mode = RightPanelMode::Browser;
            }
            let place = self.review_place.dock_place();
            self.store.update(cx, |s, _| {
                s.dock_active.remove(&place);
                s.sync_sidebar_terminal(false);
            });
            self.review_open = true;
            self.review_opening = false;
            self.review_closing = false;
            self.review_close_gen = self.review_close_gen.wrapping_add(1);
            self.review_animate = false;
            self.persist_prefs(cx);
        } else if temp_req {
            // Abertura disparada por `@flux-browser` não sobrescreve `right_panel_modes` do projeto.
            self.clear_orch_override(cx);
            self.review_auto_opened = false;
            self.right_panel_picker_for = None;
            if let Some(pid) = self.store.read(cx).focused_project() {
                self.browser_temp_for = Some(pid);
            } else {
                self.fallback_right_mode = RightPanelMode::Browser;
            }
            let place = self.review_place.dock_place();
            self.store.update(cx, |s, _| {
                s.dock_active.remove(&place);
                s.sync_sidebar_terminal(false);
            });
            self.review_open = true;
            self.review_opening = false;
            self.review_closing = false;
            self.review_close_gen = self.review_close_gen.wrapping_add(1);
            self.review_animate = false;
        } else if close_req
            && self.review_open
            && self.current_right_panel_mode(cx) == RightPanelMode::Browser
        {
            self.review_open = false;
            self.review_opening = false;
            self.review_closing = false;
            self.right_panel_picker_for = None;
            self.browser_temp_for = None;
            self.review_close_gen = self.review_close_gen.wrapping_add(1);
            self.prefs.review_open = false;
            self.prefs.save();
        }

        let on_top = self.right_panel_visible_on_top(cx);
        let mode = self.current_right_panel_mode(cx);
        let wants_browser = on_top && mode == RightPanelMode::Browser;
        let wants_terminal = on_top && mode == RightPanelMode::Terminal;
        self.store.update(cx, |s, _| {
            if wants_browser && s.browser_live() {
                s.browser.dismissed = false;
            }
            s.set_browser_watching(wants_browser);
            s.sync_sidebar_terminal(wants_terminal);
        });

        // Devolve o foco para o palco quando a superfície focada do painel direito fica oculta.
        let files_active = on_top && mode == RightPanelMode::Files;
        let browser_active = wants_browser;
        let term_active = wants_terminal;
        let picker_active = on_top && mode == RightPanelMode::Picker;
        let stale_files_focus = !files_active
            && (self
                .file_editor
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
                    .is_focused(window));
        let browser_live = self.store.read(cx).browser_live();
        let unmounted_browser_live = browser_active
            && browser_live
            && self.right_panel_focus.is_browser_unavail_focused(window);
        let unmounted_browser_unavail = browser_active
            && !browser_live
            && (self.browser_focus.is_focused(window)
                || self
                    .browser_url
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window));
        let stale_browser_focus = !browser_active
            && (self.browser_focus.is_focused(window)
                || self
                    .browser_url
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                || self.right_panel_focus.is_browser_unavail_focused(window));
        let stale_term_focus = !term_active && self.sidebar_terminal_focus.is_focused(window);
        let stale_picker_focus = !picker_active && self.right_panel_focus.is_picker_focused(window);
        let orch_active = on_top && mode == RightPanelMode::Orch;
        let dropped_orch_focus = self.orch_focus.sync_handles(orch_snap, window, cx);
        let pill_visible =
            (!orch_snap.subagents.is_empty() || !orch_snap.others.is_empty()) && !orch_active;
        let stale_orch_focus = dropped_orch_focus
            || (!orch_active && self.orch_focus.is_panel_focused(window))
            || (!pill_visible && self.orch_focus.pill.is_focused(window))
            || (orch_active && self.orch_focus.has_stale_panel_focus(window, orch_snap));
        let settings_appearance_active =
            self.settings_open && self.settings_section == SettingsSection::Appearance;
        let stale_settings_rm_focus =
            !settings_appearance_active && self.reduced_motion_focus.is_focused(window);
        if unmounted_browser_live {
            if self.store.read(cx).browser.url.trim().is_empty() {
                let fh = self.browser_url.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            } else {
                window.focus(&self.browser_focus, cx);
            }
        } else if unmounted_browser_unavail {
            window.focus(&self.right_panel_focus.br_settings, cx);
        } else if stale_files_focus
            || stale_browser_focus
            || stale_term_focus
            || stale_picker_focus
            || stale_orch_focus
            || stale_settings_rm_focus
        {
            window.focus(&self.focus, cx);
        } else if files_active
            && !self
                .store
                .read(cx)
                .active_draft()
                .is_some_and(|d| d.save_as_open)
            && self
                .save_as_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            if self.store.read(cx).has_editable_file() {
                let fh = self.file_editor.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            } else {
                let fh = self.file_search.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            }
        } else if files_active
            && !self.store.read(cx).has_editable_file()
            && self
                .file_editor
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            let fh = self.file_search.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
        }
    }

    pub(crate) fn toggle_review(&mut self, cx: &mut Context<Self>) {
        // Sob Configurações, fecha Configurações (limpando login_terminal) e mostra o painel direito.
        if self.settings_open {
            self.close_settings(cx);
            let place = self.review_place.dock_place();
            self.store.update(cx, |s, _| s.dock_active.remove(&place));
            if !self.review_allowed_for_current(cx) {
                self.orch_panel_for = None;
            }
            self.open_review(cx);
            return;
        }
        // Com um painel à frente na mesma borda, ou quando autoaberto em outro projeto,
        // abre o painel persistente no projeto atual em vez de fechar.
        let place = self.review_place.dock_place();
        let covered = self.store.update(cx, |s, _| s.dock_active.remove(&place));
        let hidden_for_current = !self.review_allowed_for_current(cx);
        if !self.review_open || self.review_closing || covered.is_some() || hidden_for_current {
            if hidden_for_current {
                self.orch_panel_for = None;
            }
            self.open_review(cx);
        } else {
            self.close_review(cx);
        }
    }

    pub(crate) fn close_palette(&mut self, cx: &mut Context<Self>) {
        if !self.palette_open || self.palette_closing {
            return;
        }
        self.palette_closing = true;
        self.palette_anim = self.palette_anim.wrapping_add(1);
        self.palette_close_gen = self.palette_close_gen.wrapping_add(1);
        let close_gen = self.palette_close_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::DURATION_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.palette_close_gen == close_gen {
                    this.palette_open = false;
                    this.palette_closing = false;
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
                self.clear_orch_override(cx);
                self.review_auto_opened = false;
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
        self.store
            .update(cx, |s, _| s.create_worktree(project_id, name));
        cx.notify();
    }

    fn execute_confirm(&mut self, action: ConfirmAction, cx: &mut Context<Self>) {
        self.confirm = None;
        match action {
            ConfirmAction::DeleteThread(id) => {
                self.store.update(cx, |s, cx| s.delete_thread(&id, cx));
            }
            ConfirmAction::RestartAssistant(id) => {
                self.store.update(cx, |s, cx| {
                    s.delete_thread(&id, cx);
                    s.start_assistant_thread(cx);
                });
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
            prompt: Some("Adicionar repositório".into()),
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
        let focused = if self.assistant_open {
            self.store.read(cx).assistant_thread_id.clone()
        } else {
            self.store.read(cx).focused.clone()
        };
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
        if self.diff_modal_open && !self.diff_modal_closing && stroke.key == "escape" {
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
        let orch_ctrl_focused = self.orch_focus.is_any_focused(window);
        let settings_ctrl_focused = self.reduced_motion_focus.is_focused(window);
        let rp_control_focused =
            rp_picker_focused || rp_unavail_focused || orch_ctrl_focused || settings_ctrl_focused;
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
        let target_question_thread = if self.assistant_open {
            self.store.read(cx).assistant_thread_id.clone()
        } else {
            self.store.read(cx).focused.clone()
        };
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
        if stroke.key.as_str() == "escape"
            && (self.pane_drag.is_some() || self.region_drag.is_some())
        {
            self.pane_drag = None;
            self.region_drag = None;
            cx.notify();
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
        let target_term = if self.settings_open {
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
            let bytes = if mods.control && mods.shift && stroke.key == "v" {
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

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let wide = !self.collapsed;
        let store = self.store.read(cx);
        let resizing_sidebar = self.drag.is_some_and(|(e, ..)| e == Edge::Sidebar);
        let animate_sidebar = docks::should_animate_panel(
            self.sidebar_animate,
            self.sidebar_anim,
            resizing_sidebar,
            false,
        );
        let fade_sidebar_text = wide && animate_sidebar;
        let label = |text: String| div().flex_1().overflow_hidden().text_ellipsis().child(text);

        let workspaces: Vec<_> = store
            .workspaces
            .iter()
            .map(|w| {
                let name = workspace_name(store, w);
                let id = w.id.clone();
                let project_id = w.project_id.clone();
                let is_wt = w.is_worktree;
                let selected = store.workspace.as_ref() == Some(&w.id);
                let state = store.workspace_state(&w.id);
                let wt_action = if is_wt {
                    let rm_id = w.id.clone();
                    div()
                        .id(SharedString::from(format!("rm-wt-{}", w.id)))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|b| b.bg(rgb(theme.raise)))
                        .active(|b| b.opacity(0.7))
                        .tooltip(|window, cx| Tooltip::new("Remover worktree").build(window, cx))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.confirm_anim += 1;
                            this.confirm = Some(ConfirmModal {
                                title: "Remover esta worktree?",
                                detail: "O diretório da worktree e alterações não commitadas nela serão removidos. A branch Git permanece no repositório.",
                                confirm_label: "Remover",
                                destructive: true,
                                action: ConfirmAction::RemoveWorkspace(rm_id.clone()),
                            });
                            cx.notify();
                        }))
                        .child(icon("x", 11., theme.mut_))
                } else {
                    div()
                        .id(SharedString::from(format!("new-wt-{}", w.id)))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|b| b.bg(rgb(theme.raise)))
                        .active(|b| b.opacity(0.7))
                        .tooltip(|window, cx| Tooltip::new("Nova worktree Git").build(window, cx))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_worktree_modal(project_id.clone(), window, cx);
                        }))
                        .child(icon("branch", 12., theme.mut_))
                };
                let hover_group = SharedString::from(format!("ws-row-{}", w.id));
                let rm_project = (!is_wt).then(|| {
                    let pid = w.project_id.clone();
                    let selector = format!("rm-project-{pid}");
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .invisible()
                        .group_hover(hover_group.clone(), |b| b.visible())
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|b| b.bg(rgb(theme.raise)))
                        .active(|b| b.opacity(0.7))
                        .tooltip(|window, cx| {
                            Tooltip::new("Remover projeto do Flux").build(window, cx)
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.ask_remove_project(pid.clone(), cx);
                        }))
                        .child(icon("trash", 12., theme.mut_))
                });
                row(SharedString::from(w.id.clone()), theme, selected)
                    .group(hover_group)
                    .when(!wide, |r| r.px_0().justify_center())
                    .when(wide && is_wt, |r| r.pl(px(18.)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.assistant_open = false;
                        this.memory_open = false;
                        this.vault_open = false;
                        this.vault_form.clear_secret(window, cx);
                        this.store.update(cx, |s, cx| {
                            s.select_workspace(Some(id.clone()), cx);
                            if this.review_open {
                                s.refresh_review();
                            }
                        });
                        cx.notify();
                    }))
                    .child(if is_wt {
                        icon("branch", 14., theme.acc).into_any_element()
                    } else {
                        square(&name).into_any_element()
                    })
                    .when(wide, |row| {
                        let lbl = label(name);
                        let lbl = if fade_sidebar_text {
                            lbl.with_animation(
                                SharedString::from(format!("ws-label-{}-{}", w.id, self.sidebar_anim)),
                                motion::anim(motion::POPOVER_MS),
                                |el, delta| el.opacity(delta),
                            )
                            .into_any_element()
                        } else {
                            lbl.into_any_element()
                        };
                        row.child(lbl)
                            .children(state_glyph(theme, state))
                            .children(rm_project)
                            .child(wt_action)
                    })
            })
            .collect();
        let loose = store.terminals.iter().any(|t| t.workspace_id.is_none());
        let followup_rows: Vec<_> = if wide {
            store
                .followups
                .values()
                .flatten()
                .filter(|t| !t.hidden)
                .map(|task| {
                    let tid = task.thread_id.clone();
                    let waiting = task.status == "waiting";
                    let badge_color = if waiting { theme.warn } else { theme.acc };
                    let badge_text = if waiting { "Aguardando" } else { "Paralelo" };
                    row(SharedString::from(format!("fu-{}", task.id)), theme, false)
                        .pl(px(22.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.store
                                .update(cx, |s, cx| s.open_followup_history(&tid, cx));
                        }))
                        .child(
                            div()
                                .flex_none()
                                .size(px(6.))
                                .rounded_full()
                                .bg(rgb(badge_color)),
                        )
                        .child(label(task.title.clone()))
                        .child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(rgb(theme.raise))
                                .text_size(px(9.5))
                                .text_color(rgb(badge_color))
                                .child(badge_text),
                        )
                })
                .collect()
        } else {
            Vec::new()
        };
        let target = self.store.clone();
        let loose_row = (loose && !workspaces.is_empty()).then(|| {
            row("loose", theme, store.workspace.is_none())
                .on_click(move |_, _, cx| target.update(cx, |s, cx| s.select_workspace(None, cx)))
                .child(icon("folder", 15., theme.mut_))
                .when(wide, |row| row.child(label("Sem workspace".into())))
        });

        let toggle = icon_button("collapse", theme, "side", "Recolher barra lateral").on_click(
            cx.listener(|this, _, _, cx| {
                this.collapsed = !this.collapsed;
                this.sidebar_anim += 1;
                this.sidebar_animate = true;
                this.persist_prefs(cx);
                cx.notify();
            }),
        );
        let mascot = img("brand/flux-icon.png")
            .flex_none()
            .size(px(22.))
            .rounded(px(6.));
        let side_grip = div()
            .id("drag-sidebar-region")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .px(px(3.))
            .h(px(22.))
            .rounded(px(5.))
            .opacity(0.35)
            .cursor_grab()
            .hover(|b| b.opacity(1.0).bg(rgb(theme.hover)))
            .tooltip(|window, cx| {
                Tooltip::new("Arraste para mover a sidebar (esquerda ↔ direita)").build(window, cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.region_drag = Some((RegionDrag::Sidebar, None));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(icon("grip", 11., theme.mut_));

        // Bloco da marca Flux: SEMPRE renderizado e protegido pelo núcleo.
        let brand = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .mb_2()
            .when(!wide, |brand| brand.flex_col().gap(px(4.)).child(mascot))
            .when(wide, |brand| {
                brand.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(8.))
                        .pl_1()
                        .child(
                            img("brand/flux-icon.png")
                                .flex_none()
                                .size(px(22.))
                                .rounded(px(6.)),
                        )
                        .child({
                            let title = div().font_weight(FontWeight::SEMIBOLD).child("Flux");
                            if fade_sidebar_text {
                                title
                                    .with_animation(
                                        SharedString::from(format!(
                                            "brand-label-{}",
                                            self.sidebar_anim
                                        )),
                                        motion::anim(motion::POPOVER_MS),
                                        |el, delta| el.opacity(delta),
                                    )
                                    .into_any_element()
                            } else {
                                title.into_any_element()
                            }
                        }),
                )
            })
            .child(side_grip)
            .child(toggle);

        let (dot, status) = if store.connected {
            (theme.ok, "Daemon ativo")
        } else {
            (theme.warn, "Reconectando")
        };
        let usage_btn = icon_button("usage", theme, "usage", "Uso das CLIs")
            .when(self.usage_open && !self.usage_closing, |b| {
                b.bg(rgb(theme.raise))
            })
            .on_click(cx.listener(|this, _, _, cx| {
                let just_closed = this
                    .usage_closed_at
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(180));
                if just_closed {
                    return;
                }
                this.usage_closed_at = None;
                if this.usage_open && !this.usage_closing {
                    this.close_usage(cx);
                } else {
                    this.open_usage(cx);
                }
            }));
        let settings_btn = icon_button("settings", theme, "settings", "Configurações")
            .when(self.settings_open, |b| b.bg(rgb(theme.raise)))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.settings_open {
                    this.close_settings(cx);
                } else {
                    this.open_settings(cx);
                }
            }));
        let foot = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .mt_2()
            .when(!wide, |foot| foot.flex_col().gap(px(4.)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .when(!wide, |grp| grp.flex_col().gap(px(4.)))
                    .child(
                        div()
                            .id("daemon")
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .when(wide, |d| d.pl_2())
                            .when(!wide, |d| d.h(px(22.)))
                            .text_size(px(11.5))
                            .text_color(rgb(theme.warn))
                            .tooltip(move |window, cx| Tooltip::new(status).build(window, cx))
                            .child(div().size(px(7.)).rounded_full().bg(rgb(dot)))
                            .when(wide && !store.connected, |daemon| daemon.child(status)),
                    )
                    .child(usage_btn)
                    .child(settings_btn),
            )
            .child(
                icon_button(
                    "theme",
                    theme,
                    if theme.dark { "sun" } else { "moon" },
                    "Alternar tema",
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_theme(window, cx))),
            );

        let custom_sidebar = self.active_slot_view(flux_protocol::SlotKind::Sidebar, cx);
        let target_w = if wide { self.sidebar_width } else { 48. };
        let (from_w, to_w) = if !animate_sidebar {
            (target_w, target_w)
        } else if wide {
            (48., self.sidebar_width)
        } else {
            (self.sidebar_width, 48.)
        };
        let anim_id = SharedString::from(format!("side-w-{}", self.sidebar_anim));

        let side = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(to_w))
            .h_full()
            .p_2()
            .overflow_hidden()
            .child(brand);

        let side = match custom_sidebar {
            Some(plugin_el) => side.child(
                div()
                    .id("sidebar-plugin-slot")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(plugin_el),
            ),
            None => side
                .child(
                    row("add-project", theme, false)
                        .tooltip(|window, cx| {
                            Tooltip::new("Adicionar repositório").build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.add_project(cx)))
                        .child(icon("plus", 15., theme.mut_))
                        .when(wide, |row| {
                            row.text_color(rgb(theme.mut_)).child("Novo projeto")
                        }),
                )
                .child({
                    let att = assistant::attention_count(store);
                    let active = self.assistant_open && !self.settings_open;
                    row("flux-assistant-entry", theme, active)
                        .debug_selector(|| "flux-assistant-entry".into())
                        .tooltip(|window, cx| Tooltip::new("Abrir o Flux Bot").build(window, cx))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_bot_page(cx);
                        }))
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(18.))
                                .rounded(px(5.))
                                .bg(rgb(theme.raise))
                                .border_1()
                                .border_color(rgb(theme.line))
                                .child(icon(
                                    "agent",
                                    11.,
                                    if active { theme.acc } else { theme.fg },
                                ))
                                .when(att > 0 && !wide, |d| {
                                    d.child(
                                        div()
                                            .absolute()
                                            .top(px(-2.))
                                            .right(px(-2.))
                                            .size(px(6.))
                                            .rounded_full()
                                            .bg(rgb(theme.warn)),
                                    )
                                }),
                        )
                        .when(wide, |r| {
                            r.child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_color(rgb(if active { theme.fg } else { theme.mut_ }))
                                    .child("Flux Bot"),
                            )
                            .when(att > 0, |r| {
                                r.child(
                                    div()
                                        .px(px(5.))
                                        .rounded_full()
                                        .bg(rgba((theme.warn << 8) | 0x26))
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(theme.warn))
                                        .child(att.to_string()),
                                )
                            })
                        })
                })
                .children(store.bot_threads.iter().map(|bot| {
                    let id = bot.id.clone();
                    let active = self.bot_panel_open && self.bot_thread.as_deref() == Some(&bot.id);
                    row(
                        SharedString::from(format!("flux-bot-entry-{}", bot.id)),
                        theme,
                        active,
                    )
                    .when(wide, |row| row.pl(px(24.)))
                    .tooltip({
                        let title: SharedString = bot.title.clone().into();
                        move |window, cx| Tooltip::new(title.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_settings(cx);
                        this.open_bot_chat(Some(id.clone()), cx);
                    }))
                    .child(icon("agent", 12., theme.mut_))
                    .when(wide, |row| {
                        let id = bot.id.clone();
                        if self.renaming_tab.as_deref() == Some(id.as_str()) {
                            return row.child(
                                div()
                                    .id("bot-rename")
                                    .debug_selector(|| "bot-rename".into())
                                    .flex_1()
                                    .min_w_0()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(|_, _, cx| cx.stop_propagation())
                                    .child(Input::new(&self.rename_tab_input).appearance(false)),
                            );
                        }
                        let rename_id = id.clone();
                        row.child(div().flex_1().min_w_0().truncate().child(bot.title.clone()))
                            .child(
                                icon_button(
                                    SharedString::from(format!("bot-rename-{id}")),
                                    theme,
                                    "pencil",
                                    "Renomear bot",
                                )
                                .size(px(18.))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("bot-rename-{id}")
                                })
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.start_tab_rename(rename_id.clone(), window, cx);
                                    },
                                )),
                            )
                            // Bots não têm aba: a exclusão fica aqui, com confirmação.
                            .child(
                                icon_button(
                                    SharedString::from(format!("bot-delete-{id}")),
                                    theme,
                                    "trash",
                                    "Excluir bot",
                                )
                                .size(px(18.))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("bot-delete-{id}")
                                })
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.close_tab(id.clone(), window, cx);
                                    },
                                )),
                            )
                    })
                }))
                .when(wide, |side| {
                    side.child(
                        div()
                            .flex_none()
                            .px_2()
                            .pt(px(10.))
                            .pb(px(4.))
                            .text_size(px(10.5))
                            .text_color(rgb(theme.mut_))
                            .child("PROJETOS"),
                    )
                })
                .child(
                    div()
                        .id("sidebar")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .gap(px(2.))
                        .overflow_y_scroll()
                        .children(workspaces)
                        .children(followup_rows)
                        .children(loose_row),
                )
                .child(foot),
        };

        if !animate_sidebar {
            side.into_any_element()
        } else {
            side.with_animation(anim_id, motion::anim(motion::STAGE_MS), move |el, delta| {
                el.w(px(from_w + (to_w - from_w) * delta))
            })
            .into_any_element()
        }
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
        let store = self.store.read(cx);
        let bot = store.bot_threads.iter().find(|t| t.id == id);
        let tab = store.tabs().into_iter().find(|t| t.id == id);
        let Some(title) = bot.map(|t| t.title.clone()).or(tab.map(|t| t.title)) else {
            return;
        };
        self.pane_drag = None;
        self.renaming_tab = Some(id);
        self.rename_tab_input.update(cx, |input, cx| {
            input.set_value(title, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn tab_context_menu(
        &self,
        id: String,
        at: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let max_left = (f32::from(window.viewport_size().width) - 172.).max(12.);
        div()
            .id("tab-menu")
            .occlude()
            .absolute()
            .left(px(f32::from(at.x).clamp(12., max_left)))
            .when(self.tabbar_edge == TabbarEdge::Top, |m| m.top(px(46.)))
            .when(self.tabbar_edge == TabbarEdge::Bottom, |m| {
                m.bottom(px(52.))
            })
            .w(px(160.))
            .p(px(6.))
            .rounded(px(10.))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tab_menu = None;
                cx.notify();
            }))
            .child(
                row("tab-menu-rename", theme, false)
                    .debug_selector(|| "tab-menu-rename".to_owned())
                    .child("Renomear")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_tab_rename(id.clone(), window, cx);
                    })),
            )
    }

    fn tabs(
        &self,
        orch_snap: &OrchSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let pane_count = store.pane_count;
        let plugin_status_items: Vec<_> =
            store.plugin_status_items.iter().take(6).cloned().collect();
        let visible = store.visible();
        let still = self.reduced_motion || cx.reduce_motion();
        // A página do Flux Bot não mostra as conversas de nenhum projeto.
        let project_tabs = if self.assistant_open {
            Vec::new()
        } else {
            store.tabs()
        };
        let tabs: Vec<_> = project_tabs
            .into_iter()
            .map(|t| {
                let on = visible.contains(&t.id);
                let renaming = self.renaming_tab.as_deref() == Some(t.id.as_str());
                let id = t.id.clone();
                let drag_id = t.id.clone();
                let rename_id = t.id.clone();
                let menu_id = t.id.clone();
                let plugin = t.plugin;
                let close_id = t.id.clone();
                let chat_tab = t.chat;
                let worktree = store
                    .workspaces
                    .iter()
                    .any(|w| w.is_worktree && Some(&w.id) == t.workspace_id.as_ref());
                let target = self.store.clone();
                let title_el: AnyElement = if renaming {
                    div()
                        .id(SharedString::from(format!("tab-rename-wrap-{}", t.id)))
                        .w(px(140.))
                        .flex_none()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(Input::new(&self.rename_tab_input).appearance(false))
                        .into_any_element()
                } else {
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(t.title.clone())
                        .into_any_element()
                };
                div()
                    .id(SharedString::from(format!("tab-{}", t.id)))
                    .debug_selector({
                        let id = t.id.clone();
                        move || format!("tab-{id}")
                    })
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .max_w(px(230.))
                    .h(px(30.))
                    .pl(px(10.))
                    .pr(px(5.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(on, |tab| tab.bg(rgb(theme.raise)))
                    .when(!on, |tab| {
                        tab.text_color(rgb(theme.mut_))
                            .hover(|tab| tab.bg(rgb(theme.hover)))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            if event.click_count >= 2 && !plugin {
                                this.start_tab_rename(rename_id.clone(), window, cx);
                                cx.stop_propagation();
                                return;
                            }
                            let start = (event.position.x.into(), event.position.y.into());
                            this.pane_drag = Some(PaneDrag::TabToPane {
                                tab_id: drag_id.clone(),
                                start,
                                active: false,
                                hover_idx: None,
                            });
                            cx.stop_propagation();
                        }),
                    )
                    .when(!plugin, |tab| {
                        tab.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                this.tab_menu = Some((menu_id.clone(), event.position));
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.renaming_tab.is_some() {
                            return;
                        }
                        this.close_settings(cx);
                        this.assistant_open = false;
                        this.memory_open = false;
                        this.vault_open = false;
                        this.vault_form.clear_secret(window, cx);
                        target.update(cx, |s, cx| s.select_tab(&id, cx));
                        cx.notify();
                    }))
                    .child(icon(tab_icon(store, &t), 14., theme.mut_))
                    .child(title_el)
                    .when(worktree, |tab| tab.child(icon("branch", 11., theme.acc)))
                    .children(state_glyph(theme, t.state))
                    .child(
                        div()
                            .id(SharedString::from(format!("tab-close-{}", t.id)))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|b| b.bg(rgb(theme.hover)))
                            .tooltip(move |window, cx| {
                                Tooltip::new(if chat_tab {
                                    "Excluir conversa"
                                } else {
                                    "Fechar terminal"
                                })
                                .build(window, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(close_id.clone(), window, cx);
                            }))
                            .child(icon("x", 11., theme.mut_)),
                    )
                    .when(t.state == AgentState::Working, |tab| {
                        tab.child(tab_beam::tab_beam(
                            SharedString::from(format!("tab-beam-{}", t.id)),
                            7.,
                            theme.acc,
                            still,
                        ))
                    })
                    .into_any_element()
            })
            .collect();

        let tabbar_grip = div()
            .id("drag-tabbar-region")
            .debug_selector(|| "drag-tabbar-region".to_owned())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .px(px(4.))
            .h(px(24.))
            .rounded(px(5.))
            .opacity(0.35)
            .cursor_grab()
            .hover(|b| b.opacity(1.0).bg(rgb(theme.hover)))
            .tooltip(|window, cx| {
                Tooltip::new("Arraste para mover a barra de abas (topo ↔ base)").build(window, cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.region_drag = Some((RegionDrag::Tabbar, None));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(icon("grip", 11., theme.mut_));

        if let Some(plugin_tabbar) = self.active_slot_view(flux_protocol::SlotKind::Tabbar, cx) {
            return div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .h(px(48.))
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .child(tabbar_grip)
                .child(div().flex_1().min_w_0().child(plugin_tabbar))
                .into_any_element();
        }

        let client_decorations = matches!(window.window_decorations(), Decorations::Client { .. });
        let split = self.store.clone();
        div()
            .id("tabbar-root")
            .debug_selector(|| "tabbar-root".to_owned())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .h(px(48.))
            .w_full()
            .min_w_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    this.tabbar_move_armed = !window.is_maximized()
                        && !window.default_prevented()
                        && this.region_drag.is_none()
                        && this.pane_drag.is_none();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.tabbar_move_armed = false;
                }),
            )
            .child(tabbar_grip)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .gap(px(2.))
                    .overflow_hidden()
                    .child(tab_strip::tab_strip(&self.tabs_scroll, tabs, theme, window))
                    .child(
                        icon_button("new-tab", theme, "plus", "Nova aba (Chat ou CLI)")
                            .debug_selector(|| "new-tab".to_owned())
                            .flex_none()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                    this.new_anchor_x = Some(event.position.x.into());
                                    cx.stop_propagation();
                                }),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let just_closed = this
                                    .new_closed_at
                                    .is_some_and(|t| t.elapsed() < Duration::from_millis(180));
                                if just_closed {
                                    return;
                                }
                                this.new_closed_at = None;
                                if this.new_open && !this.new_closing {
                                    this.close_new_menu(cx);
                                } else {
                                    this.open_new_menu(cx);
                                }
                            })),
                    ),
            )
            // Faixa mínima garantida fora do overflow_hidden para arrastar a janela
            // mesmo com muitas abas ou pílulas de status.
            .child(
                div()
                    .id("tabbar-drag-gap")
                    .debug_selector(|| "tabbar-drag-gap".to_owned())
                    .flex_none()
                    .w(px(32.))
                    .h_full(),
            )
            .children(plugin_status_items.into_iter().map(|item| {
                let dot_color = match item.tone.as_str() {
                    "info" => theme.acc,
                    "success" => theme.ok,
                    "warn" => theme.warn,
                    "error" => theme.bad,
                    _ => theme.mut_,
                };
                let tip = item.tooltip.clone().unwrap_or_else(|| item.text.clone());
                let clickable = item.command_id.is_some();
                let pid = item.plugin_id.clone();
                let cmd = item.command_id.clone();
                let store_ref = self.store.clone();
                div()
                    .id(SharedString::from(format!(
                        "st-pill-{}-{}",
                        item.plugin_id, item.item_id
                    )))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(24.))
                    .px(px(8.))
                    .max_w(px(180.))
                    .rounded_full()
                    .bg(rgb(theme.hover))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .when(clickable, |p| {
                        p.cursor_pointer()
                            .hover(|b| b.bg(rgb(theme.raise)))
                            .on_click(move |_, _, cx| {
                                if let Some(cmd_id) = cmd.as_deref() {
                                    store_ref.update(cx, |s, _| {
                                        s.plugin_command_exec(&pid, cmd_id);
                                    });
                                }
                            })
                    })
                    .child(
                        div()
                            .flex_none()
                            .size(px(6.))
                            .rounded_full()
                            .bg(rgb(dot_color)),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.fg))
                            .child(item.text.clone()),
                    )
            }))
            .children({
                let viewing_orch = self.right_panel_visible_on_top(cx)
                    && self.current_right_panel_mode(cx) == RightPanelMode::Orch;
                ((!orch_snap.subagents.is_empty() || !orch_snap.others.is_empty()) && !viewing_orch)
                    .then(|| orch_reopen_pill(orch_snap, &self.orch_focus.pill, window, theme, cx))
            })
            .child(
                icon_button(
                    "split",
                    theme,
                    "split",
                    "Dividir painéis (1–4)  Ctrl+Shift+D",
                )
                .when(pane_count > 1, |button| button.bg(rgb(theme.raise)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| split.update(cx, |s, cx| s.toggle_split(cx))),
            )
            .child(
                icon_button(
                    "review-toggle",
                    theme,
                    "side-right",
                    "Painel direito  Ctrl+B",
                )
                .when(self.right_panel_visible_on_top(cx), |button| {
                    button.bg(rgb(theme.raise))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| this.toggle_review(cx))),
            )
            .when(client_decorations, |bar| {
                bar.child(
                    icon_button("minimize", theme, "minus", "Minimizar")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, window, _| window.minimize_window()),
                )
                .child(
                    icon_button("maximize", theme, "square", "Maximizar")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, window, _| window.zoom_window()),
                )
                .child(
                    icon_button("quit", theme, "x", "Fechar janela")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.request_close_window(window, cx);
                        })),
                )
            })
            .into_any_element()
    }

    fn panes(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let store = self.store.read(cx);
        let area = div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .gap_2();

        let mut all = store.all_tabs();
        let panes: Vec<Tab> = store
            .visible()
            .into_iter()
            .filter_map(|id| all.iter().position(|t| t.id == id).map(|at| all.remove(at)))
            .collect();
        if panes.is_empty() {
            let has_projects = !store.workspaces.is_empty();
            let (name, tip, caption) = if has_projects {
                (
                    "plus",
                    "Nova conversa  Ctrl+Shift+T",
                    "Nada aberto neste workspace",
                )
            } else {
                ("folder", "Adicionar repositório", "Nenhum projeto aberto")
            };
            return area.items_center().justify_center().child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(
                        icon_button("empty-action", theme, name, tip)
                            .size(px(44.))
                            .border_1()
                            .border_color(rgb(theme.line))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if has_projects {
                                    this.store.update(cx, |s, _| s.new_default_thread());
                                } else {
                                    this.add_project(cx);
                                }
                            })),
                    )
                    .child(div().text_color(rgb(theme.mut_)).child(caption)),
            );
        }
        let focused = store.focused.clone();
        let pane_count = panes.len();
        let mut panes: Vec<_> = panes
            .into_iter()
            .enumerate()
            .map(|(pane_idx, tab)| {
                let on = focused.as_ref() == Some(&tab.id);
                self.pane(tab, pane_idx, pane_count, on, cx)
            })
            .collect();
        if panes.len() <= 2 {
            area.children(panes)
        } else {
            let bottom = panes.split_off(2);
            let row_el = |children: Vec<Stateful<Div>>| {
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .gap_2()
                    .children(children)
            };
            area.flex_col().child(row_el(panes)).child(row_el(bottom))
        }
    }

    /// Cards de Ambiente e de alterações da conversa em foco: (expandidos, minimizado).
    fn git_cards(
        &self,
        thread: &flux_protocol::Thread,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Option<AnyElement>) {
        let theme = self.theme;
        let store = self.store.read(cx);
        let workspace = store
            .workspaces
            .iter()
            .find(|w| w.id == thread.workspace_id);
        let project_id = workspace.map(|w| w.project_id.clone());
        let project = store
            .projects
            .iter()
            .find(|p| Some(&p.id) == project_id.as_ref())
            .map(|p| p.name.clone());
        let env_places = self.env_card_open.then(|| {
            let places: Vec<Workspace> = store
                .workspaces
                .iter()
                .filter(|w| Some(&w.project_id) == project_id.as_ref())
                .cloned()
                .collect();
            let branches = project_id
                .as_ref()
                .and_then(|id| store.branches.get(id))
                .cloned()
                .unwrap_or_default();
            (places, branches, store.ws_status.changes.len())
        });
        let git_panel = store.git_panel().filter(|_| store.ui_privileged);
        // Em repositório Git o card nunca some: sem mudanças ele só fica minimizado.
        let show_diff_card = store.ws_status.branch.is_some()
            || !store.ws_status.changes.is_empty()
            || git_panel.is_some_and(|p| p.pending());
        let status = show_diff_card.then(|| (store.ws_status.clone(), store.ws_diff_rows.clone()));
        let git_owned = git_panel.cloned();
        // Painel do bot aberto na mesma coluna: só ele fica expandido.
        let folded = self.rail && self.bot_panel_open;
        let (expanded, pill) = match status {
            Some((st, rows)) if !self.prefs.diff_card_open || folded => (
                None,
                Some(diff_pill_view(&st, &rows, project.as_deref(), theme, cx)),
            ),
            Some((st, rows)) => {
                let form = (self.commit_open
                    && self.commit_ws.as_deref() == Some(&thread.workspace_id))
                .then_some(CommitForm {
                    message: &self.commit_message,
                    branch: &self.commit_branch,
                    name: &self.identity_name,
                    email: &self.identity_email,
                });
                let composing = form.is_some();
                // Cópia: os botões precisam do contexto mutável.
                let actions = git_owned.as_ref().and_then(|panel| {
                    let still = self.reduced_motion || cx.reduce_motion();
                    git_actions(
                        panel,
                        &st,
                        thread,
                        form,
                        self.confirm_merge,
                        still,
                        theme,
                        cx,
                    )
                });
                let card = diff_card_view(
                    &st,
                    &rows,
                    self.diff_card_anim,
                    actions,
                    project.as_deref(),
                    composing,
                    theme,
                    cx,
                );
                (Some(card), None)
            }
            None => (None, None),
        };
        // O card Ambiente entra na mesma coluna, acima do de alterações.
        let expanded = match env_places {
            Some((places, branches, changes)) => {
                let env = env_card(&places, &branches, &thread.workspace_id, changes, theme, cx);
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(env)
                        .children(expanded)
                        .into_any_element(),
                )
            }
            None => expanded,
        };
        (expanded, pill)
    }

    /// Coluna fixa à direita: alterações no topo, Flux Bot e bots embaixo.
    fn side_rail(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let thread = {
            let store = self.store.read(cx);
            // Com um terminal em foco, o card segue o projeto pela primeira conversa dele.
            let workspace = store.focused_workspace();
            store
                .focused
                .as_ref()
                .and_then(|id| store.threads.iter().find(|t| t.id == *id))
                .or_else(|| {
                    store.threads.iter().find(|t| {
                        Some(&t.workspace_id) == workspace.as_ref() && !store.is_bot_thread(&t.id)
                    })
                })
                .cloned()
        };
        let (expanded, pill) = thread.map_or((None, None), |thread| self.git_cards(&thread, cx));
        let bot = self.bot_surface(window, cx);
        div()
            .id("side-rail")
            .debug_selector(|| "side-rail".into())
            .flex()
            .flex_col()
            .flex_none()
            .items_end()
            .min_h_0()
            .w(px(RAIL_WIDTH))
            .gap_2()
            .child(
                div()
                    .id("side-rail-cards")
                    .flex()
                    .flex_col()
                    .flex_none()
                    .items_end()
                    .gap_2()
                    .px_2()
                    .max_h(relative(0.65))
                    .overflow_y_scroll()
                    .children(expanded)
                    .children(pill),
            )
            // Os bots se posicionam dentro do espaço que sobra, sem cobrir os cards.
            .child(div().relative().flex_1().w_full().min_h_0().child(bot))
    }

    fn pane(
        &self,
        tab: Tab,
        pane_idx: usize,
        pane_count: usize,
        on: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let id = tab.id.clone();
        let scroll_id = tab.id.clone();
        let chat_pane = tab.chat;
        let plugin_pane = tab.plugin;

        let body = if chat_pane {
            let store = self.store.read(cx);
            let state = store.chats.get(&tab.id);
            let thread = store.threads.iter().find(|t| t.id == tab.id);
            match (state, thread, self.composers.get(&tab.id)) {
                (Some(state), Some(thread), Some(composer)) => {
                    // A conversa precisa do `cx` livre para registrar os cliques.
                    let (state, thread, providers, orchestrators, active_orch, model_cache, skills) = (
                        state.clone(),
                        thread.clone(),
                        store.providers.clone(),
                        store.orchestrators.clone(),
                        store.thread_orchestrators.get(&tab.id).cloned(),
                        store.model_cache.clone(),
                        store.skills.clone(),
                    );
                    let open = self.open_turn.as_ref();
                    let open_cfg = self.open_config.as_ref();
                    let browsing = self.browse_provider.as_deref();
                    let browsing_orch = self.browse_orchestrator.as_deref();
                    let pending_q_owned = store.pending_questions.get(&tab.id).cloned();
                    let answered_q_owned = store
                        .answered_questions
                        .get(&tab.id)
                        .cloned()
                        .unwrap_or_default();
                    let answered_times_owned = store.answered_question_times.clone();
                    let pending_cred_owned = store
                        .pending_credentials
                        .get(&tab.id)
                        .and_then(|list| list.first())
                        .cloned();
                    let resolved_creds_owned = store
                        .resolved_credentials
                        .get(&tab.id)
                        .cloned()
                        .unwrap_or_default();
                    let pending_wt_owned = store
                        .pending_worktrees
                        .get(&tab.id)
                        .and_then(|list| list.first())
                        .cloned();
                    let ui_privileged = store.ui_privileged;
                    let daemon_connected = store.connected;
                    let queued_owned = store
                        .queued_prompts
                        .get(&tab.id)
                        .cloned()
                        .unwrap_or_default();
                    let followups_owned = store.followups.get(&tab.id).cloned().unwrap_or_default();
                    let subagents = store.subagents.get(&tab.id).cloned().unwrap_or_default();
                    let pending_q = pending_q_owned
                        .as_ref()
                        .and_then(|req| self.question_drafts.get(&tab.id).map(|d| (req, d)));
                    let pending_cred = pending_cred_owned.as_ref().and_then(|req| {
                        let ready = store.has_credential_token(&req.request_id);
                        self.credential_drafts
                            .get(&req.request_id)
                            .map(|d| (req, d, ready))
                    });
                    let pending_vault_owned = store
                        .pending_vault_approvals
                        .get(&tab.id)
                        .and_then(|list| list.first())
                        .cloned();
                    let pending_vault = pending_vault_owned
                        .as_ref()
                        .map(|req| (req, store.has_vault_token(&req.request_id)));
                    let animate_last_turn = self
                        .last_sent_turn
                        .as_ref()
                        .filter(|(id, _)| id == &tab.id)
                        .map(|(_, idx)| *idx);
                    let draft_atts: Vec<flux_protocol::ChatAttachment> = self
                        .draft_attachments
                        .get(&tab.id)
                        .cloned()
                        .unwrap_or_default();
                    // Com a coluna da direita, os cards saem de cima da conversa.
                    let (diff_card_expanded, diff_card_pill) = if on && !self.rail {
                        self.git_cards(&thread, cx)
                    } else {
                        (None, None)
                    };
                    chat(
                        &state,
                        &thread,
                        &providers,
                        &orchestrators,
                        active_orch.as_deref(),
                        &model_cache,
                        &skills,
                        composer,
                        &self.store,
                        open,
                        open_cfg,
                        browsing,
                        browsing_orch,
                        self.config_anim,
                        &self.model_search,
                        &self.open_thoughts,
                        &self.open_activities,
                        self.drag.is_some(),
                        self.mention_idx,
                        self.mention_anim,
                        &self.mention_scroll,
                        self.mention_dismissed.as_deref(),
                        animate_last_turn,
                        pending_q,
                        &answered_q_owned,
                        &answered_times_owned,
                        pending_cred,
                        pending_vault,
                        &resolved_creds_owned,
                        pending_wt_owned.as_ref(),
                        ui_privileged,
                        daemon_connected,
                        &queued_owned,
                        &followups_owned,
                        &subagents,
                        self.expanded_agent_lists.contains(&tab.id),
                        self.orch_minimized.contains(&tab.id),
                        self.orch_closing.contains(&tab.id),
                        false,
                        diff_card_expanded,
                        diff_card_pill,
                        &draft_atts,
                        &self.font_family,
                        self.font_size,
                        theme,
                        cx,
                    )
                    .into_any_element()
                }
                _ => div().flex_1().into_any_element(),
            }
        } else if plugin_pane {
            let (block, p_state, p_err) = {
                let s = self.store.read(cx);
                let blk = s.plugin_blocks.iter().find(|b| b.id == tab.id).cloned();
                let (st, er) = blk
                    .as_ref()
                    .and_then(|b| s.plugins.iter().find(|p| p.id == b.plugin_id))
                    .map(|p| (p.state, p.error.clone()))
                    .unwrap_or((flux_protocol::PluginState::Stopped, None));
                (blk, st, er)
            };
            match block {
                Some(blk) => plugin_block_view(
                    &blk,
                    p_state,
                    p_err.as_deref(),
                    &self.plugin_inputs,
                    &self.store,
                    theme,
                ),
                None => div().flex_1().into_any_element(),
            }
        } else {
            div()
                .flex_1()
                .min_h_0()
                .p_3()
                .child(terminal(self.store.clone(), tab.id.clone(), theme, on))
                .into_any_element()
        };

        let store = self.store.read(cx);
        let split = store.pane_count > 1;
        let (name, exit, cwd) = if chat_pane {
            let thread = store.threads.iter().find(|t| t.id == tab.id);
            let name = thread
                .map(|t| provider_label(&t.provider_id))
                .unwrap_or_default();
            (name, None, None)
        } else if plugin_pane {
            (tab.title.clone(), None, None)
        } else {
            let info = store.terminals.iter().find(|t| t.id == tab.id);
            (
                tab.title.clone(),
                info.and_then(|t| t.exit_code)
                    .map(|code| format!("saiu com {code}")),
                info.map(|t| t.cwd.clone()),
            )
        };
        let place = store
            .workspaces
            .iter()
            .find(|w| Some(&w.id) == tab.workspace_id.as_ref())
            .map(|w| match &w.branch {
                Some(branch) => format!("{} / {branch}", workspace_name(store, w)),
                None => workspace_name(store, w),
            })
            .or(cwd)
            .unwrap_or_default();

        let drop_label = match &self.pane_drag {
            Some(PaneDrag::SwapPane {
                from_idx,
                active: true,
                hover_idx: Some(idx),
                ..
            }) if *idx == pane_idx && *from_idx != pane_idx => Some("Trocar posição"),
            Some(PaneDrag::TabToPane {
                active: true,
                hover_idx: Some(idx),
                ..
            }) if *idx == pane_idx => Some("Soltar aba neste painel"),
            _ => None,
        };

        let close_btn = (pane_count > 1).then(|| {
            icon_button(
                SharedString::from(format!("pane-close-{pane_idx}")),
                theme,
                "x",
                "Fechar painel",
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.store
                    .update(cx, |s, cx| s.close_pane_slot(pane_idx, cx));
                this.persist_prefs(cx);
                cx.notify();
            }))
        });

        let header: Option<AnyElement> = if let Some(plugin_header) =
            self.active_slot_view(flux_protocol::SlotKind::Header, cx)
        {
            Some(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .min_h(px(38.))
                    .w_full()
                    .min_w_0()
                    .pl(px(8.))
                    .pr(px(4.))
                    .overflow_hidden()
                    .cursor_grab()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, _| {
                            let start = (event.position.x.into(), event.position.y.into());
                            this.pane_drag = Some(PaneDrag::SwapPane {
                                from_idx: pane_idx,
                                start,
                                active: false,
                                hover_idx: None,
                            });
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(plugin_header),
                    )
                    .children(close_btn)
                    .into_any_element(),
            )
        } else if chat_pane && pane_count == 1 {
            None
        } else if chat_pane {
            Some(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_end()
                    .h(px(26.))
                    .px_2()
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .cursor_grab()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, _| {
                            let start = (event.position.x.into(), event.position.y.into());
                            this.pane_drag = Some(PaneDrag::SwapPane {
                                from_idx: pane_idx,
                                start,
                                active: false,
                                hover_idx: None,
                            });
                        }),
                    )
                    .children(close_btn)
                    .into_any_element(),
            )
        } else {
            Some(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .h(px(38.))
                    .pl(px(10.))
                    .pr(px(6.))
                    .min_w_0()
                    .whitespace_nowrap()
                    .cursor_grab()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, _| {
                            let start = (event.position.x.into(), event.position.y.into());
                            this.pane_drag = Some(PaneDrag::SwapPane {
                                from_idx: pane_idx,
                                start,
                                active: false,
                                hover_idx: None,
                            });
                        }),
                    )
                    .child(
                        div()
                            .max_w(px(260.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(rgb(theme.mut_))
                            .child(place),
                    )
                    .children(exit.map(|text| div().text_color(rgb(theme.mut_)).child(text)))
                    .children(close_btn)
                    .into_any_element(),
            )
        };

        div()
            .id(SharedString::from(format!("pane-{}", tab.id)))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(if split && on { theme.focus } else { theme.line }))
            .overflow_hidden()
            .bg(rgb(theme.pane))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                let Some(drag) = this.pane_drag.as_mut() else {
                    return;
                };
                match drag {
                    PaneDrag::SwapPane {
                        active: true,
                        hover_idx,
                        ..
                    }
                    | PaneDrag::TabToPane {
                        active: true,
                        hover_idx,
                        ..
                    } if *hover_idx != Some(pane_idx) => {
                        *hover_idx = Some(pane_idx);
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    // Na conversa o teclado fica com o campo de mensagem.
                    if !chat_pane {
                        this.focus.focus(window, cx);
                    }
                    this.store.update(cx, |s, cx| s.select_tab(&id, cx));
                }),
            )
            .when(!chat_pane && !plugin_pane, |pane| {
                pane.on_scroll(
                    cx.listener(move |this, event, _, cx| this.on_scroll(&scroll_id, event, cx)),
                )
            })
            .children(header)
            .child(body)
            .children(drop_label.map(|label| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(10.))
                    .border_2()
                    .border_color(rgb(theme.acc))
                    .bg(rgba((theme.acc << 8) | 0x26))
                    .child(
                        div()
                            .px_3()
                            .py(px(6.))
                            .rounded_full()
                            .bg(rgb(theme.pane))
                            .border_1()
                            .border_color(rgb(theme.acc))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.fg))
                            .child(label),
                    )
            }))
    }

    /// Menu do botão de nova aba: escolher entre Chat (ACP) ou abrir uma CLI no terminal.
    fn new_menu(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let cli_rows: Vec<_> = store
            .providers
            .iter()
            .filter(|p| p.available)
            .map(|p| {
                let id = p.id.clone();
                let base = p.base.as_deref().unwrap_or(&p.id);
                let cmd = cli_interactive_command(base, &p.command);
                let title = p.label.clone().unwrap_or_else(|| provider_label(&id));
                let pid = id.clone();
                row(SharedString::from(format!("cli-{id}")), theme, false)
                    .child(icon(provider_icon(base), 14., theme.mut_))
                    .child(title)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.new_open = false;
                        this.new_cli_step = false;
                        this.close_settings(cx);
                        this.store.update(cx, |s, _| {
                            s.new_cli_terminal(cmd.clone(), Some(pid.clone()))
                        });
                        cx.notify();
                    }))
            })
            .collect();

        let plugin_rows: Vec<_> = store
            .plugins
            .iter()
            .filter(|p| p.state != flux_protocol::PluginState::Disabled)
            .flat_map(|p| {
                p.blocks.iter().map(|b| {
                    let pid = p.id.clone();
                    let bid = b.id.clone();
                    let title = b.title.clone();
                    let ico = if b.kind == "tui" { "term" } else { "settings" };
                    row(
                        SharedString::from(format!("new-plg-{pid}-{bid}")),
                        theme,
                        false,
                    )
                    .child(icon(ico, 14., theme.mut_))
                    .child(title)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.new_open = false;
                        this.close_settings(cx);
                        this.store
                            .update(cx, |s, _| s.open_plugin_block(&pid, &bid));
                        cx.notify();
                    }))
                })
            })
            .collect();
        let has_plugins = !plugin_rows.is_empty();
        let browser_live = store.browser_live();

        let body = if !self.new_cli_step {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    row("new-chat", theme, false)
                        .child(icon("agent", 14., theme.acc))
                        .child("Chat")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.new_open = false;
                            this.close_settings(cx);
                            this.store.update(cx, |s, _| s.new_default_thread());
                            cx.notify();
                        })),
                )
                .child(
                    row("new-cli-step", theme, false)
                        .child(icon("term", 14., theme.mut_))
                        .child(div().flex_1().child("CLI"))
                        .child(div().text_color(rgb(theme.mut_)).child("›"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.new_cli_step = true;
                            cx.notify();
                        })),
                )
                .when(browser_live, |menu| {
                    menu.child(
                        row("new-browser", theme, false)
                            .child(icon("globe", 14., theme.mut_))
                            .child("Navegador")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_open = false;
                                this.close_settings(cx);
                                let place = this.review_place.dock_place();
                                this.store.update(cx, |s, _| {
                                    s.dock_active.remove(&place);
                                });
                                this.set_right_panel_mode(RightPanelMode::Browser, window, cx);
                                if !this.review_open || this.review_closing {
                                    this.open_review(cx);
                                }
                                this.review_opening = false;
                                this.review_animate = false;
                                cx.notify();
                            })),
                    )
                })
                .when(has_plugins, |menu| {
                    menu.child(
                        div()
                            .mt_1()
                            .pt_1()
                            .border_t_1()
                            .border_color(rgb(theme.line))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(plugin_rows),
                    )
                })
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    row("new-cli-back", theme, false)
                        .child(div().text_color(rgb(theme.mut_)).child("‹"))
                        .child(div().text_color(rgb(theme.mut_)).child("Voltar"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.new_cli_step = false;
                            cx.notify();
                        })),
                )
                .children(cli_rows)
                .child(
                    div()
                        .mt_1()
                        .pt_1()
                        .border_t_1()
                        .border_color(rgb(theme.line))
                        .child(
                            row("new-cli-shell", theme, false)
                                .child(icon("term", 14., theme.mut_))
                                .child("Shell")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.new_open = false;
                                    this.new_cli_step = false;
                                    this.close_settings(cx);
                                    this.store.update(cx, |s, _| s.new_terminal());
                                    cx.notify();
                                })),
                        ),
                )
        };

        let win_w: f32 = window.viewport_size().width.into();
        let fallback_x = if self.collapsed { 56. } else { 220. };
        let anchor_x = self.new_anchor_x.unwrap_or(fallback_x);
        let menu_left = (anchor_x - 20.).clamp(12., (win_w - 230.).max(12.));

        div()
            .id("new-menu")
            .occlude()
            .absolute()
            .left(px(menu_left))
            .when(self.tabbar_edge == TabbarEdge::Top, |m| m.top(px(46.)))
            .when(self.tabbar_edge == TabbarEdge::Bottom, |m| {
                m.bottom(px(52.))
            })
            .w(px(220.))
            .p(px(6.))
            .rounded(px(10.))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.close_new_menu(cx);
            }))
            .child(body)
            .with_animation(
                SharedString::from(if self.new_closing {
                    format!("new-pop-close-{}", self.new_anim)
                } else {
                    format!("new-pop-open-{}", self.new_anim)
                }),
                motion::anim(motion::POPOVER_MS),
                {
                    let closing = self.new_closing;
                    move |el, delta| {
                        if closing {
                            el.mt(px(8.0 * delta)).opacity(1.0 - delta)
                        } else {
                            el.mt(px(8.0 * (1.0 - delta))).opacity(delta)
                        }
                    }
                },
            )
    }

    fn ask_remove_project(&mut self, project_id: String, cx: &mut Context<Self>) {
        self.confirm_anim += 1;
        self.confirm = Some(if self.store.read(cx).project_has_drafts(&project_id) {
            ConfirmModal {
                title: "Há arquivos não salvos",
                detail: "Salve ou descarte os rascunhos deste projeto antes de removê-lo.",
                confirm_label: "Entendi",
                destructive: false,
                action: ConfirmAction::Dismiss,
            }
        } else {
            // A contagem de credenciais do modal depende da lista do cofre.
            self.store.update(cx, |s, _| s.refresh_vault());
            ConfirmModal {
                title: "Remover projeto do Flux?",
                detail: "",
                confirm_label: "Remover do Flux",
                destructive: true,
                action: ConfirmAction::RemoveProject(project_id),
            }
        });
        cx.notify();
    }

    /// Avisos da remoção de projeto, recalculados a cada quadro a partir do estado atual.
    fn remove_project_body(&self, project_id: &str, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let store = self.store.read(cx);
        let ids: Vec<&str> = store
            .workspaces
            .iter()
            .filter(|w| w.project_id == project_id)
            .map(|w| w.id.as_str())
            .collect();
        let agents = store
            .threads
            .iter()
            .filter(|t| ids.contains(&t.workspace_id.as_str()))
            .filter(|t| {
                matches!(
                    t.state,
                    AgentState::Working | AgentState::WaitingApproval | AgentState::WaitingInput
                )
            })
            .count();
        let terminals = store
            .terminals
            .iter()
            .filter(|t| t.exit_code.is_none())
            .filter(|t| {
                t.workspace_id
                    .as_deref()
                    .is_some_and(|id| ids.contains(&id))
            })
            .count();
        let credentials = project_credentials(store, project_id);
        let worktrees: Vec<String> = store
            .workspaces
            .iter()
            .filter(|w| w.project_id == project_id && w.is_worktree)
            .map(|w| w.path.clone())
            .collect();
        let line = |color: u32, text: String| div().text_color(rgb(color)).child(text);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(px(13.))
            .line_height(px(19.))
            .child(line(
                theme.mut_,
                "Conversas, histórico e memórias deste projeto serão apagados. Não há como desfazer."
                    .into(),
            ))
            .when(agents + terminals > 0, |d| {
                d.child(line(
                    theme.warn,
                    format!(
                        "Em execução e serão encerrados: {agents} agente(s) e {terminals} terminal(is)."
                    ),
                ))
            })
            .when(credentials > 0, |d| {
                d.child(line(
                    theme.bad,
                    format!(
                        "{credentials} credencial(is) do Cofre serão apagadas, inclusive do chaveiro do sistema."
                    ),
                ))
            })
            .when(!worktrees.is_empty(), |d| {
                d.child(line(
                    theme.mut_,
                    format!(
                        "{} worktree(s) continuam no disco, com suas branches, mas saem do Flux:",
                        worktrees.len()
                    ),
                ))
                .child(
                    div()
                        .id("remove-project-worktrees")
                        .flex()
                        .flex_col()
                        .max_h(px(92.))
                        .overflow_y_scroll()
                        .px(px(10.))
                        .py_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(rgb(theme.mut_))
                        .children(worktrees),
                )
            })
            .child(line(
                theme.fg,
                "Nenhum arquivo do projeto é apagado do computador.".into(),
            ))
    }

    /// Modal próprio de confirmação (AMOLED / Branco Gelo, animado).
    fn confirm_modal(&self, modal: &ConfirmModal, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let action = modal.action.clone();
        let accent = if modal.destructive {
            theme.bad
        } else {
            theme.acc
        };
        let backdrop_bg = if theme.dark {
            hsla(0., 0., 0., 0.62)
        } else {
            hsla(222. / 360., 0.35, 0.12, 0.24)
        };
        let anim_id = SharedString::from(format!("confirm-modal-{}", self.confirm_anim));
        let project = match &modal.action {
            ConfirmAction::RemoveProject(id) => Some(id.clone()),
            _ => None,
        };
        let title = project
            .as_ref()
            .and_then(|id| {
                let store = self.store.read(cx);
                store.projects.iter().find(|p| &p.id == id)
            })
            .map_or_else(
                || modal.title.to_owned(),
                |p| format!("Remover “{}” do Flux?", p.name),
            );
        let body = project.as_ref().map(|id| self.remove_project_body(id, cx));
        let dismiss = matches!(modal.action, ConfirmAction::Dismiss);

        div()
            .id("confirm-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(backdrop_bg)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.confirm = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("confirm-card")
                    .occlude()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .w(px(if body.is_some() { 440. } else { 396. }))
                    .p_5()
                    .rounded(px(14.))
                    .bg(rgb(theme.pane))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .shadow_xl()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .map(|d| match body {
                                Some(body) => d.child(body),
                                None => d.child(
                                    div()
                                        .text_size(px(13.))
                                        .line_height(px(19.))
                                        .text_color(rgb(theme.mut_))
                                        .child(modal.detail),
                                ),
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .pt_1()
                            .when(!dismiss, |d| {
                                d.child(
                                    div()
                                        .id("confirm-cancel")
                                        .px(px(14.))
                                        .py(px(7.))
                                        .rounded(px(8.))
                                        .bg(rgb(theme.hover))
                                        .border_1()
                                        .border_color(rgb(theme.line))
                                        .text_size(px(12.5))
                                        .text_color(rgb(theme.fg))
                                        .cursor_pointer()
                                        .hover(|b| b.bg(rgb(theme.raise)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm = None;
                                            cx.notify();
                                        }))
                                        .child("Cancelar"),
                                )
                            })
                            .child(
                                div()
                                    .id("confirm-ok")
                                    .debug_selector(|| "confirm-ok".into())
                                    .px(px(14.))
                                    .py(px(7.))
                                    .rounded(px(8.))
                                    .bg(rgb(accent))
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(if theme.dark { 0x050608 } else { 0xffffff }))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.execute_confirm(action.clone(), cx);
                                    }))
                                    .child(modal.confirm_label),
                            ),
                    )
                    .with_animation(anim_id, motion::anim(motion::OVERLAY_MS), |el, delta| {
                        el.opacity(delta).mt(px(14. * (1. - delta)))
                    }),
            )
    }

    fn worktree_modal_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let anim_id = SharedString::from(format!("wt-modal-{}", self.worktree_anim));
        div()
            .id("wt-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(if theme.dark { 0x000000b3 } else { 0x0c111d66 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.worktree_modal = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("wt-card")
                    .flex()
                    .flex_col()
                    .w(px(400.))
                    .p(px(18.))
                    .gap(px(12.))
                    .rounded(px(14.))
                    .bg(rgb(theme.pane))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon("branch", 15., theme.acc))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Nova Worktree Git"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme.mut_))
                            .child(
                                "Cria uma cópia isolada em nova branch (flux/<nome>) para trabalhar em paralelo sem tocar na branch atual.",
                            ),
                    )
                    .child(
                        div()
                            .px_2()
                            .py(px(4.))
                            .rounded(px(8.))
                            .bg(rgb(theme.hover))
                            .border_1()
                            .border_color(rgb(theme.line))
                            .child(gpui_kit::component::input::Input::new(&self.worktree_input).appearance(false)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                div()
                                    .id("wt-cancel")
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(8.))
                                    .bg(rgb(theme.hover))
                                    .border_1()
                                    .border_color(rgb(theme.line))
                                    .text_size(px(12.5))
                                    .cursor_pointer()
                                    .hover(|b| b.bg(rgb(theme.raise)))
                                    .active(|b| b.opacity(0.75))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.worktree_modal = None;
                                        cx.notify();
                                    }))
                                    .child("Cancelar"),
                            )
                            .child(
                                div()
                                    .id("wt-create")
                                    .px(px(14.))
                                    .py(px(6.))
                                    .rounded(px(8.))
                                    .bg(rgb(theme.acc))
                                    .text_color(rgb(0x000000))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(12.5))
                                    .cursor_pointer()
                                    .active(|b| b.opacity(0.8))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_worktree(window, cx);
                                    }))
                                    .child("Criar worktree"),
                            ),
                    )
                    .with_animation(
                        anim_id,
                        motion::anim(motion::OVERLAY_MS),
                        |el, delta| el.opacity(delta).mt(px(12. * (1. - delta))),
                    ),
            )
    }

    /// Modal centralizado de uso e quotas reais (5h, semanal e limites reportados pelas CLIs).
    fn usage_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let loading = store.usage_loading;
        let focused_provider_id = store.focused.as_deref().and_then(|fid| {
            store
                .threads
                .iter()
                .find(|t| t.id == fid)
                .map(|t| t.provider_id.as_str())
        });
        let rows: Vec<_> = store
            .usage
            .iter()
            .map(|u| {
                let ico = provider_icon(u.base.as_deref().unwrap_or(&u.provider_id));
                let title = u
                    .label
                    .clone()
                    .unwrap_or_else(|| provider_label(&u.provider_id));
                let turns_txt = if u.turns == 1 {
                    "1 turno no Flux".to_owned()
                } else {
                    format!("{} turnos no Flux", u.turns)
                };
                let in_use = is_active_usage_provider(&u.provider_id, focused_provider_id);
                let in_use_badge = in_use.then(|| {
                    div()
                        .px(px(7.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .bg(rgba(if theme.dark { 0x6cc58b24 } else { 0x17734a1c }))
                        .border_1()
                        .border_color(rgb(theme.ok))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.ok))
                        .child("Em uso")
                });
                let plan_badge = u.plan.as_ref().map(|plan| {
                    div()
                        .px(px(7.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .bg(rgb(theme.raise))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.acc))
                        .child(plan.clone())
                });
                let has_quota = has_quota_windows(&u.windows);
                let display_windows: Vec<_> = u
                    .windows
                    .iter()
                    .filter(|w| {
                        has_quota
                            || w.used_percent.is_some()
                            || !(w.label == "Quota" && w.detail.contains("Indisponível"))
                    })
                    .collect();
                let has_windows = !display_windows.is_empty();
                let win_rows: Vec<_> = display_windows
                    .into_iter()
                    .map(|w| {
                        let bar = w.used_percent.map(|used| {
                            let is_context = w.label == "Contexto ativo";
                            let remaining = (100. - used).clamp(0., 100.);
                            let fill = if is_context { used } else { remaining };
                            let color = if is_context {
                                if used >= 85. { theme.warn } else { theme.acc }
                            } else if remaining <= 5. {
                                theme.bad
                            } else if remaining <= 20. {
                                theme.warn
                            } else {
                                theme.acc
                            };
                            div()
                                .w_full()
                                .h(px(5.))
                                .rounded_full()
                                .bg(rgb(theme.line))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative((fill / 100.).clamp(0., 1.)))
                                        .rounded_full()
                                        .bg(rgb(color)),
                                )
                        });
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .text_size(px(12.))
                                    .child(div().text_color(rgb(theme.mut_)).child(w.label.clone()))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme.fg))
                                            .child(w.detail.clone()),
                                    ),
                            )
                            .children(bar)
                    })
                    .collect();

                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(14.))
                    .rounded(px(10.))
                    .bg(rgb(theme.hover))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon(ico, 15., theme.acc))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.))
                                    .child(title),
                            )
                            .children(in_use_badge)
                            .children(plan_badge)
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme.mut_))
                                    .child(turns_txt),
                            ),
                    )
                    .when(!has_quota, |card| {
                        card.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme.mut_))
                                .child("Limite indisponível"),
                        )
                    })
                    .when(has_windows, |card| {
                        card.child(div().flex().flex_col().gap(px(9.)).children(win_rows))
                    })
            })
            .collect();
        let empty = rows.is_empty();

        let closing = self.usage_closing;
        let duration = if closing {
            motion::CLOSE_MS
        } else {
            motion::DURATION_MS
        };
        div()
            .id("usage-backdrop")
            // Fechando, os cliques já chegam ao que está embaixo.
            .when(!closing, |d| d.occlude())
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(if theme.dark { 0x000000b3 } else { 0x0c111d66 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_usage(cx);
                }),
            )
            .child(
                div()
                    .id("usage-card")
                    .flex()
                    .flex_col()
                    .w(px(560.))
                    .max_h(px(580.))
                    .rounded(px(14.))
                    .bg(rgb(theme.pane))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .px(px(18.))
                            .py(px(14.))
                            .border_b_1()
                            .border_color(rgb(theme.line))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("Uso e Quotas"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(rgb(theme.mut_))
                                            .child(
                                                "Limites reais restantes (5h e semanal) por CLI",
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .id("usage-refresh")
                                            .px(px(10.))
                                            .py(px(5.))
                                            .rounded(px(7.))
                                            .bg(rgb(theme.hover))
                                            .border_1()
                                            .border_color(rgb(theme.line))
                                            .text_size(px(11.5))
                                            .text_color(rgb(theme.fg))
                                            .cursor_pointer()
                                            .hover(|b| b.bg(rgb(theme.raise)))
                                            .active(|b| b.opacity(0.75))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.store
                                                    .update(cx, |s, cx| s.refresh_usage(true, cx));
                                            }))
                                            .child(if loading {
                                                "Atualizando…"
                                            } else {
                                                "Atualizar"
                                            }),
                                    )
                                    .child(
                                        icon_button("usage-close", theme, "x", "Fechar").on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.close_usage(cx);
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("usage-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p(px(16.))
                            .child(div().flex().flex_col().gap(px(10.)).children(rows))
                            .when(empty, |box_| {
                                box_.child(
                                    div()
                                        .py_6()
                                        .text_center()
                                        .text_size(px(12.5))
                                        .text_color(rgb(theme.mut_))
                                        .child("Consultando quotas reais das CLIs…"),
                                )
                            }),
                    )
                    .with_animation(
                        SharedString::from(if self.usage_closing {
                            format!("usage-card-close-{}", self.usage_anim)
                        } else {
                            format!("usage-card-open-{}", self.usage_anim)
                        }),
                        motion::anim(duration),
                        move |el, delta| {
                            if closing {
                                el.mt(px(10.0 * delta))
                            } else {
                                el.opacity(delta).mt(px(10.0 * (1.0 - delta)))
                            }
                        },
                    ),
            )
            // O fundo escuro some junto com o card, não depois dele.
            .with_animation(
                SharedString::from(format!("usage-backdrop-{closing}-{}", self.usage_anim)),
                motion::anim(duration),
                move |el, delta| el.opacity(if closing { 1.0 - delta } else { 1.0 }),
            )
    }
}

fn is_active_usage_provider(
    usage_provider_id: &str,
    focused_thread_provider_id: Option<&str>,
) -> bool {
    focused_thread_provider_id == Some(usage_provider_id)
}

fn has_quota_windows(windows: &[flux_protocol::UsageWindow]) -> bool {
    windows
        .iter()
        .any(|w| w.label != "Contexto ativo" && w.used_percent.is_some())
}

fn cli_interactive_command(provider_id: &str, acp_command: &[String]) -> Vec<String> {
    match provider_id {
        "claude" => vec!["claude".into()],
        "codex" => vec!["codex".into()],
        "antigravity" => vec!["agy".into()],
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

/// Largura reservada aos cards flutuantes, igual minimizados ou expandidos.
const RAIL_WIDTH: f32 = 388.;
/// Abaixo disso a coluna roubaria espaço demais da conversa.
const RAIL_MIN_WINDOW: f32 = 1100.;

fn workspace_name(store: &Store, workspace: &Workspace) -> String {
    let project = store.projects.iter().find(|p| p.id == workspace.project_id);
    match project {
        Some(project) if !workspace.is_worktree => project.name.clone(),
        _ => workspace.name.clone(),
    }
}

impl Shell {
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
            title: "Reiniciar daemon para autenticar",
            detail: "Reiniciar o daemon encerra terminais e agentes ativos. Seus rascunhos no editor serão preservados em memória.",
            confirm_label: "Reiniciar daemon",
            destructive: false,
            action: ConfirmAction::RestartDaemonForUiAuth,
        });
        self.confirm_anim = self.confirm_anim.wrapping_add(1);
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
                        s.error = Some(format!("Falha ao exportar rascunho: {err}"));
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
            self.clear_orch_override(cx);
            self.review_auto_opened = false;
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
            self.clear_orch_override(cx);
            self.review_auto_opened = false;
            self.right_panel_picker_for = None;
            self.browser_temp_for = None;
            if let Some(pid) = self.store.read(cx).focused_project() {
                self.right_panel_modes
                    .insert(pid, RightPanelMode::Files.as_str().into());
            } else {
                self.fallback_right_mode = RightPanelMode::Files;
            }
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
        let file_noun = if count == 1 { "arquivo" } else { "arquivos" };
        let summary = if has_conflict {
            format!("Há {count} {file_noun} com alterações pendentes (incluindo conflitos).")
        } else {
            format!("Há {count} {file_noun} com alterações não salvas.")
        };
        let backdrop_bg = if theme.dark {
            hsla(0., 0., 0., 0.62)
        } else {
            hsla(222. / 360., 0.35, 0.12, 0.24)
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
                    .rounded(px(6.))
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
                            .child(if conflict { "Conflito" } else { "Não salvo" }),
                    )
            })
            .collect();
        let extra = count.saturating_sub(5);

        div()
            .id("close-unsaved-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(backdrop_bg)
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
                div()
                    .id("close-unsaved-card")
                    .key_context(TERMINAL_CONTEXT)
                    .track_focus(&self.close_modal_focus)
                    .occlude()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .w(px(420.))
                    .p_5()
                    .rounded(px(14.))
                    .bg(rgb(theme.pane))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .shadow_xl()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Alterações não salvas"),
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
                                    .child(format!("+{extra} arquivo(s)")),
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
                                div()
                                    .id("close-unsaved-cancel")
                                    .debug_selector(|| "close-unsaved-cancel".to_owned())
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(8.))
                                    .bg(rgb(theme.hover))
                                    .border_1()
                                    .border_color(rgb(theme.line))
                                    .text_size(px(12.5))
                                    .text_color(rgb(theme.fg))
                                    .when(!saving, |b| {
                                        b.cursor_pointer()
                                            .hover(|h| h.bg(rgb(theme.raise)))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.close_modal_open = false;
                                                this.focus.focus(window, cx);
                                                cx.notify();
                                            }))
                                    })
                                    .when(saving, |b| b.opacity(0.55))
                                    .child("Cancelar"),
                            )
                            .child(
                                div()
                                    .id("close-unsaved-discard")
                                    .debug_selector(|| "close-unsaved-discard".to_owned())
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(8.))
                                    .bg(rgb(theme.pane))
                                    .border_1()
                                    .border_color(rgb(theme.bad))
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme.bad))
                                    .when(!saving, |b| {
                                        b.cursor_pointer()
                                            .hover(|h| h.bg(rgb(theme.hover)))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.store.update(cx, |s, _| {
                                                    s.discard_all_drafts_for_close();
                                                });
                                                this.allow_window_close = true;
                                                this.close_modal_open = false;
                                                window.remove_window();
                                            }))
                                    })
                                    .when(saving, |b| b.opacity(0.55))
                                    .child("Descartar"),
                            )
                            .child(
                                div()
                                    .id("close-unsaved-save")
                                    .debug_selector(|| "close-unsaved-save".to_owned())
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(8.))
                                    .bg(rgb(theme.acc))
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(if theme.dark { 0x05070b } else { 0xffffff }))
                                    .when(!saving, |b| {
                                        b.cursor_pointer().hover(|h| h.opacity(0.9)).on_click(
                                            cx.listener(|this, _, window, cx| {
                                                let can_close = this
                                                    .store
                                                    .update(cx, |s, _| s.begin_close_save());
                                                if can_close {
                                                    this.allow_window_close = true;
                                                    this.close_modal_open = false;
                                                    window.remove_window();
                                                } else {
                                                    this.sync_file_editor(window, cx);
                                                    cx.notify();
                                                }
                                            }),
                                        )
                                    })
                                    .when(saving, |b| b.opacity(0.7))
                                    .child(if saving { "Salvando…" } else { "Salvar" }),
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
        let orch_snap = if self.drag.is_none()
            && self.float_drag.is_none()
            && self.region_drag.is_none()
            && self.pane_drag.is_none()
        {
            self.drain_plugin_app_actions(window, cx);
            self.sync_theme(window, cx);
            self.sync_composers(window, cx);
            self.sync_commit_form(window, cx);
            self.sync_question_drafts(window, cx);
            self.sync_credential_drafts(window, cx);
            self.sync_plugin_inputs(window, cx);
            self.sync_file_editor(window, cx);
            // Calcula após todas as mutações de sync para nunca usar snapshot obsoleto.
            let snap = self.orch_snapshot(cx);
            self.sync_right_panel_state(&snap, window, cx);
            self.sync_slots_to_daemon(cx);
            snap
        } else {
            self.orch_snapshot(cx)
        };
        self.sync_continuous_animations(&orch_snap, window, cx);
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
        self.rail =
            !self.settings_open && f32::from(window.viewport_size().width) >= RAIL_MIN_WINDOW;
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
                    &providers,
                    &orchestrators,
                    self.confirm_delete_orch.as_deref(),
                    &plugins,
                    &official,
                    self.confirm_delete_plugin.as_deref(),
                    self.settings_section,
                    self.settings_section_anim,
                    voice_section,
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
                self.assistant_view(cx)
            } else {
                self.panes(cx).into_any_element()
            };
            let docked = self.dock_layout(stage, &orch_snap, window, cx);
            docked.into_any_element()
        };
        let tabbar_el = self.tabs(&orch_snap, window, cx).into_any_element();
        let main_col = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .when(self.sidebar_side == SidebarSide::Left, |c| c.pr_2())
            .when(self.sidebar_side == SidebarSide::Right, |c| c.pl_2())
            .pb_2();
        let main_stage = if self.rail {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(main_stage)
                .child(self.side_rail(window, cx))
                .into_any_element()
        } else {
            main_stage.into_any_element()
        };
        let main_col = if self.tabbar_edge == TabbarEdge::Top {
            main_col.child(tabbar_el).child(main_stage)
        } else {
            main_col.child(main_stage).child(tabbar_el)
        }
        .children(error.map(|error| {
            div()
                .flex_none()
                .pt_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(rgb(theme.bad))
                .child(error)
        }));

        // Janela estreita: os bots voltam a flutuar sobre o conteúdo.
        let bot_surface = (!self.rail && !self.settings_open).then(|| self.bot_surface(window, cx));
        let term_ctx = self.terminal_key_context_active(window, cx);
        let root = div()
            .relative()
            .flex()
            .when(self.sidebar_side == SidebarSide::Right, |root| {
                root.flex_row_reverse()
            })
            .size_full()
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
                    } else if this.orch_focus.is_any_focused(window)
                        || this.reduced_motion_focus.is_focused(window)
                    {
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
            .children(bot_surface)
            .children(self.region_drop_zones())
            .children(self.kill_switch_toast_view(cx))
            .children(self.plugin_toasts_view(cx))
            .children(update_notice(&self.updater, theme, cx))
            .children(self.attention_view(cx))
            .when(self.usage_open, |root| root.child(self.usage_modal(cx)))
            .when(self.worktree_modal.is_some(), |root| {
                root.child(self.worktree_modal_view(cx))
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
            .when_some(self.tab_menu.clone(), |root, (id, at)| {
                root.child(self.tab_context_menu(id, at, window, cx))
            })
            .when(self.diff_modal_open, |root| {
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
                    self.diff_modal_anim,
                    self.diff_modal_closing,
                    theme,
                    cx,
                ))
            })
            .children(
                self.confirm
                    .as_ref()
                    .map(|modal| self.confirm_modal(modal, cx)),
            )
            .when(self.close_modal_open, |root| {
                root.child(self.unsaved_close_modal(cx))
            })
            .children(
                self.preview_attachment
                    .clone()
                    .map(|att| attachments::lightbox_overlay(&att, theme, cx)),
            )
            .capture_action(cx.listener(Self::on_paste_action));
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
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn end_position_handles_ascii_unicode_and_multiline() {
        assert_eq!(end_position(""), InputPosition::new(0, 0));
        assert_eq!(
            end_position("oi @claude/sonnet "),
            InputPosition::new(0, 18)
        );
        assert_eq!(
            end_position("linha 1\n@plugin-flux "),
            InputPosition::new(1, 13)
        );
        assert_eq!(end_position("🚀 @codex "), InputPosition::new(0, 10));
    }
}

#[cfg(test)]
mod settings_tests {
    use super::{SettingsSection, Shell};
    use flux_protocol::OfficialPlugin;

    #[gpui::test]
    fn update_notice_opens_the_updates_section(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let updater = shell.update(cx, |shell, _| shell.updater.clone());
        updater.update(cx, |u, cx| {
            u.releases = vec![crate::update::Release {
                version: "99.0.0".into(),
                prerelease: false,
                date: "30/12/2026".into(),
                notes: "- Novidade".into(),
                page: "https://github.com/GuilhermeFelix95/flux".into(),
                package: Some(crate::update::Package {
                    name: "flux-ade_99.0.0_amd64.deb".into(),
                    url: String::new(),
                    sha_url: String::new(),
                    size: 1,
                }),
            }];
            u.notice = true;
            cx.notify();
        });
        cx.run_until_parked();
        let open = cx
            .debug_bounds("update-open")
            .expect("aviso de versão nova");
        cx.simulate_click(open.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(shell.read_with(cx, |shell, _| shell.settings_open));
        assert!(!updater.read_with(cx, |u, _| u.notice));
        assert!(cx.debug_bounds("check-updates").is_some());
        assert!(cx.debug_bounds("download-99.0.0").is_some());
        // Build do repositório não instala pacote.
        assert!(cx.debug_bounds("install-update").is_none());
    }

    #[gpui::test]
    fn closing_settings_returns_to_the_chat_at_once(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        shell.update(cx, |shell, cx| {
            shell.open_settings(cx);
            assert!(shell.settings_open);
            shell.close_settings(cx);
            eprintln!("settings_open após fechar: {}", shell.settings_open);
            assert!(!shell.settings_open, "o chat só volta depois de um timer");
        });
    }

    #[gpui::test]
    fn vault_hidden_by_confirm_and_preview_attachment_clears_secret(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        shell.update_in(cx, |shell, window, cx| {
            shell.assistant_open = true;
            shell.vault_open = true;
            shell
                .vault_form
                .field_value
                .update(cx, |st, cx| st.set_value("SECRET_CONFIRM_1", window, cx));
            assert!(!shell.vault_hidden_by_overlay());

            shell.confirm = Some(super::ConfirmModal {
                title: "Confirmar",
                detail: "Detalhe",
                confirm_label: "OK",
                destructive: false,
                action: super::ConfirmAction::RestartDaemonForUiAuth,
            });
            assert!(shell.vault_hidden_by_overlay());
            shell.sync_vault_overlay_clear(window, cx);
            assert!(!shell.vault_open, "vault deve fechar quando confirm abre");
            assert!(
                shell.vault_form.field_value.read(cx).value().is_empty(),
                "segredo deve estar limpo quando confirm abre"
            );

            shell.confirm = None;
            shell.vault_open = true;
            shell
                .vault_form
                .field_value
                .update(cx, |st, cx| st.set_value("SECRET_PREVIEW_2", window, cx));
            assert!(!shell.vault_hidden_by_overlay());

            shell.preview_attachment = Some(flux_protocol::ChatAttachment {
                id: "att1".into(),
                label: "img.png".into(),
                kind: "image".into(),
                path: "/tmp/img.png".into(),
                mime_type: "image/png".into(),
                size_bytes: 12,
            });
            assert!(shell.vault_hidden_by_overlay());
            shell.sync_vault_overlay_clear(window, cx);
            assert!(
                !shell.vault_open,
                "vault deve fechar quando preview_attachment abre"
            );
            assert!(
                shell.vault_form.field_value.read(cx).value().is_empty(),
                "segredo deve estar limpo quando preview_attachment abre"
            );
        });
    }

    #[gpui::test]
    fn voice_models_are_visible_in_dedicated_settings(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        shell.update(cx, |shell, cx| {
            shell.open_settings(cx);
            shell.set_settings_section(SettingsSection::Voice, cx);
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("settings-voice-models").is_some());
    }

    #[gpui::test]
    fn flux_bot_and_bots_never_become_project_tabs(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, _| shell.store.clone());
        let thread = |id: &str| flux_protocol::Thread {
            id: id.into(),
            workspace_id: "ws".into(),
            provider_id: "mock".into(),
            title: id.into(),
            mode: "ask".into(),
            state: flux_protocol::AgentState::Idle,
        };
        store.update(cx, |store, cx| {
            store.workspace = Some("ws".into());
            store.threads = vec![thread("projeto"), thread("flux"), thread("bot")];
            store.assistant_thread_id = Some("flux".into());
            store.bot_threads = vec![thread("bot")];
            cx.notify();
        });
        let tabs: Vec<String> =
            store.read_with(cx, |s, _| s.tabs().into_iter().map(|t| t.id).collect());
        assert_eq!(tabs, ["projeto"]);

        // Na página do Flux Bot nenhuma aba de projeto aparece, e a coluna continua lá.
        shell.update(cx, |shell, cx| shell.open_bot_page(cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-projeto").is_none());
        assert!(cx.debug_bounds("side-rail").is_some());
        assert!(cx.debug_bounds("flux-bot-card").is_some());

        assert!(
            cx.debug_bounds("bot-delete-bot").is_some(),
            "bot sem aba ainda pode ser excluído"
        );

        assert!(cx.debug_bounds("flux-restart").is_some());
        let rename = cx.debug_bounds("bot-rename-bot").expect("renomear");
        cx.simulate_click(rename.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("bot-rename").is_some(),
            "campo de nome aberto"
        );

        // Abrir um bot mostra o painel dele sem sair da página.
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.open_linked_thread("bot", false, window, cx);
                assert!(shell.assistant_open && shell.bot_panel_open);
                assert_eq!(shell.bot_thread.as_deref(), Some("bot"));
            });
        });
    }

    #[gpui::test]
    fn flux_bot_opens_in_the_main_area_not_in_another_window(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        shell.update(cx, |shell, cx| {
            shell.bot_panel_open = true;
            cx.notify();
        });
        cx.run_until_parked();
        let full = cx.debug_bounds("flux-assistant-entry").expect("entrada");
        cx.simulate_click(full.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);
        shell.update(cx, |shell, _| {
            assert!(shell.assistant_open && !shell.bot_panel_open);
        });
    }

    #[gpui::test]
    fn compact_bot_chat_offers_the_model_picker(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell.bot_panel_open = true;
            cx.notify();
            shell.store.clone()
        });
        store.update(cx, |store, cx| {
            store.assistant_thread_id = Some("bot".into());
            store.threads.push(flux_protocol::Thread {
                id: "bot".into(),
                workspace_id: "ws".into(),
                provider_id: "mock".into(),
                title: "Bot".into(),
                mode: "ask".into(),
                state: flux_protocol::AgentState::Idle,
            });
            store.chats.entry("bot".into()).or_default();
            cx.notify();
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let button = cx.debug_bounds("flux-bot-model").expect("botão do modelo");
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        shell.update(cx, |shell, _| {
            assert_eq!(
                shell.open_config,
                Some(("bot".into(), crate::blocks::chat::BOT_MODEL_POPOVER.into()))
            );
        });
    }

    #[gpui::test]
    fn minimized_bots_stack_and_reopen_with_one_click(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, _| shell.store.clone());
        store.update(cx, |store, cx| {
            for id in ["x", "y"] {
                store.bot_threads.push(flux_protocol::Thread {
                    id: id.into(),
                    workspace_id: "ws".into(),
                    provider_id: "mock".into(),
                    title: id.into(),
                    mode: "ask".into(),
                    state: flux_protocol::AgentState::Idle,
                });
            }
            cx.notify();
        });
        shell.update(cx, |shell, cx| {
            shell.open_bot_chat(Some("x".into()), cx);
            shell.open_bot_chat(Some("y".into()), cx);
            shell.bot_panel_open = false;
            cx.notify();
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let flux = cx.debug_bounds("flux-bot-card").expect("Flux Bot");
        let x = cx.debug_bounds("bot-chip-x").expect("x");
        let y = cx.debug_bounds("bot-chip-y").expect("y");
        assert!(y.bottom() <= x.top() && x.bottom() <= flux.top());
        cx.simulate_click(x.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        shell.update(cx, |shell, _| {
            assert!(shell.bot_panel_open);
            assert_eq!(shell.bot_thread.as_deref(), Some("x"));
        });
        // Com o painel aberto, os outros continuam a um clique.
        assert!(cx.debug_bounds("bot-chip-y").is_some());
    }

    #[gpui::test]
    fn spoken_text_goes_to_the_bot_that_dictated(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        shell.update(cx, |shell, cx| {
            shell.bot_panel_open = true;
            cx.notify();
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        shell.update_in(cx, |shell, window, cx| {
            let panel = shell.bot_panel.clone().expect("painel");
            panel.update(cx, |panel, cx| {
                // Conversa já trocada: vai para o rascunho dela, sem enviar.
                panel.insert_spoken(Some("x".into()), "para o x", true, window, cx);
                assert_eq!(panel.draft(Some("x"), cx), "para o x");
                panel.insert_spoken(None, "olá", false, window, cx);
                panel.insert_spoken(None, "mundo", false, window, cx);
                assert_eq!(panel.draft(None, cx), "olá mundo");
            });
        });
    }

    #[gpui::test]
    fn a_bot_only_uses_saved_logins_after_the_user_allows_it(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell.bot_panel_open = true;
            cx.notify();
            shell.store.clone()
        });
        store.update(cx, |store, cx| {
            store.connected = true;
            store.ui_privileged = true;
            store.assistant_thread_id = Some("bot".into());
            store.threads.push(flux_protocol::Thread {
                id: "bot".into(),
                workspace_id: "ws".into(),
                provider_id: "mock".into(),
                title: "Bot".into(),
                mode: "ask".into(),
                state: flux_protocol::AgentState::Idle,
            });
            store.chats.entry("bot".into()).or_default();
            store.bot_access.insert("bot".into(), Some(false));
            store.take_sent_messages();
            cx.notify();
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let toggle = cx.debug_bounds("flux-bot-logins").expect("botão de logins");
        cx.simulate_click(toggle.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        store.update(cx, |store, _| {
            let sent = store.take_sent_messages();
            let request = sent
                .iter()
                .find(|m| m["method"] == "bot.browser_access")
                .expect("pedido");
            assert_eq!(request["params"]["allow"], true);
        });
    }

    #[gpui::test]
    fn flux_bot_queue_opens_from_the_compact_chat(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell.bot_panel_open = true;
            cx.notify();
            shell.store.clone()
        });
        store.update(cx, |store, cx| {
            store.assistant_thread_id = Some("bot".into());
            store.chats.entry("bot".into()).or_default().apply(
                "turn_started",
                1,
                &serde_json::json!({"prompt": "Primeira mensagem"}),
            );
            store.queued_prompts.insert(
                "bot".into(),
                vec![
                    serde_json::from_value(
                        serde_json::json!({"id":"q2","thread_id":"bot","text":"Segunda mensagem",
                   "created_at":1,"status":"awaiting_turn"}),
                    )
                    .unwrap(),
                ],
            );
            cx.notify();
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let button = cx.debug_bounds("flux-bot-queue").expect("botão da fila");
        assert!(cx.debug_bounds("flux-bot-queue-items").is_none());
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("flux-bot-queue-items").is_some());
    }

    #[gpui::test]
    fn flux_bot_activity_appears_in_another_conversations_orchestration(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, _| shell.store.clone());
        store.update(cx, |store, cx| {
            for (id, state) in [
                ("normal", flux_protocol::AgentState::Idle),
                ("bot", flux_protocol::AgentState::Working),
            ] {
                store.threads.push(flux_protocol::Thread {
                    id: id.into(),
                    workspace_id: "ws".into(),
                    provider_id: "mock".into(),
                    title: id.into(),
                    mode: "ask".into(),
                    state,
                });
            }
            store.focused = Some("normal".into());
            store.assistant_thread_id = Some("bot".into());
            cx.notify();
        });
        shell.update(cx, |shell, cx| {
            let snapshot = shell.orch_snapshot(cx);
            assert_eq!(snapshot.planner_thread_id.as_deref(), Some("normal"));
            assert!(snapshot.others.iter().any(|other| other.thread_id == "bot"
                && other.label == "Flux Bot"
                && other.tone == crate::blocks::orchestration::OrchDotTone::Active));
        });
    }

    #[gpui::test]
    fn chat_link_opens_local_html_in_active_browser(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell.store.update(cx, |store, _| {
                store.connected = true;
                store.official.push(OfficialPlugin {
                    id: "browser".into(),
                    installed: true,
                    enabled: true,
                    engine: "chrome".into(),
                    engines: vec!["chrome".into()],
                    enabled_engines: vec!["chrome".into()],
                    ..OfficialPlugin::default()
                });
                store.take_sent_messages();
            });
            shell.open_chat_link("/tmp/Meu mockup #1.html", cx);
            shell.store.clone()
        });
        store.update(cx, |store, _| {
            let sent = store.take_sent_messages();
            let navigation = sent
                .iter()
                .find(|m| m["method"] == "browser.navigate")
                .unwrap();
            assert_eq!(
                navigation["params"]["url"],
                "file:///tmp/Meu%20mockup%20%231.html"
            );
            assert!(store.browser.temp_requested || store.browser.watching);
        });
    }

    #[gpui::test]
    fn browser_report_completion_preserves_window(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, _| shell.store.clone());
        store.update(cx, |s, cx| {
            let chat = s.chats.entry("report".into()).or_default();
            chat.apply(
                "turn_started",
                1,
                &serde_json::json!({"prompt":"@flux-browser chromium"}),
            );
            chat.apply("message", 1, &serde_json::json!({"text":"Relatório final"}));
            s.threads.push(flux_protocol::Thread {
                id: "report".into(),
                workspace_id: "test".into(),
                provider_id: "test".into(),
                title: "Relatório".into(),
                mode: "ask".into(),
                state: flux_protocol::AgentState::Working,
            });
            s.open_browser();
            cx.notify();
        });
        cx.run_until_parked();
        for (method, kind) in [
            ("acp.event", "turn_finished"),
            ("acp.event", "state"),
            ("browser.closed", ""),
        ] {
            store.update(cx, |s, cx| {
                s.on_message(serde_json::json!({"method":method,"params":{
                    "thread_id":"report","turn":1,"kind":kind,"data":{"state":"done","status":"completed"}
                }}));
                cx.notify();
            });
            cx.run_until_parked();
            store.update(cx, |s, _| assert!(!s.chats["report"].turns[0].running));
            let windows = cx.update(|_, app| app.windows().len());
            eprintln!("{method} {kind}: {windows} janela(s)");
            assert_eq!(windows, 1);
            assert!(cx.debug_bounds("browser-panel").is_some());
        }
    }

    #[gpui::test]
    fn browser_panel_can_open_and_close_without_a_page(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, _| shell.store.clone());
        for open in [true, false] {
            store.update(cx, |s, cx| {
                if open {
                    s.open_browser();
                } else {
                    s.close_browser();
                }
                cx.notify();
            });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("browser-panel").is_some(), open);
            assert_eq!(cx.debug_bounds("browser-close").is_some(), open);
        }
    }

    #[gpui::test]
    fn github_error_is_visible_when_install_form_is_closed(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        shell.update(cx, |shell, cx| {
            shell.store.update(cx, |s, _| s.ui_privileged = false);
            shell.open_settings(cx);
            shell.set_settings_section(SettingsSection::Plugins, cx);
            shell.store.update(cx, |s, cx| {
                s.github_error = Some("falha de rede".into());
                cx.notify();
            });
        });
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1400.), gpui_kit::px(2000.)));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(
            cx.debug_bounds("github-error").is_some(),
            "erro deve aparecer com formulário fechado"
        );
    }

    #[gpui::test]
    fn notification_switches_are_on_by_default_and_listed_in_settings(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        shell.update(cx, |shell, cx| {
            assert_eq!(shell.prefs.notifications, None);
            assert_eq!(shell.prefs.notification_sound, None);
            shell.open_settings(cx);
            shell.set_settings_section(SettingsSection::Notifications, cx);
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-notify").is_some());
        assert!(cx.debug_bounds("settings-notify-sound").is_some());
    }

    #[gpui::test]
    fn github_install_confirmation_offers_explicit_choice(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell.store.update(cx, |s, _| s.ui_privileged = false);
            shell.open_settings(cx);
            shell.set_settings_section(SettingsSection::Plugins, cx);
            shell.store.clone()
        });
        store.update(cx, |s, cx| {
            s.github_installed = Some(serde_json::json!({"id":"temas","name":"Temas","url":"https://github.com/exemplo/temas.git"}));
            cx.notify();
        });
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1400.), gpui_kit::px(2000.)));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("github-activate").is_some());
        let keep = cx
            .debug_bounds("github-leave-disabled")
            .expect("opção de manter desativado");
        cx.simulate_click(keep.center(), gpui_kit::Modifiers::default());
        assert!(store.read_with(cx, |s, _| s.github_installed.is_none()));
    }

    #[gpui::test]
    fn reserve_selector_picks_provider_then_model(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell.open_settings(cx);
            shell.set_settings_section(SettingsSection::Providers, cx);
            shell.store.clone()
        });
        store.update(cx, |s, cx| {
            s.connected = true;
            s.ui_privileged = true;
            s.providers = serde_json::from_value(serde_json::json!([{
                "id": "codex", "command": ["codex-acp"], "available": true,
                "config_options": [{"id": "model", "name": "Model", "category": "model",
                    "current": "a", "options": [{"value": "smart", "name": "Smart"}]}]
            }]))
            .unwrap();
            s.take_sent_messages();
            cx.notify();
        });
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1400.), gpui_kit::px(3000.)));
        let click = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
            for _ in 0..3 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            let bounds = cx.debug_bounds(selector).expect(selector);
            cx.simulate_click(bounds.center(), gpui_kit::Modifiers::default());
        };
        for (selector, model) in [
            ("reserve-provider-codex", None),
            ("reserve-model-smart", Some("smart")),
        ] {
            click(cx, selector);
            let id = store.update(cx, |s, cx| {
                let sent = s.take_sent_messages();
                let request = sent
                    .iter()
                    .find(|m| m["method"] == "acp.reserve_set")
                    .expect("escolha enviada");
                assert_eq!(request["params"]["provider"], "codex");
                assert_eq!(request["params"]["model"].as_str(), model);
                let id = request["id"].clone();
                s.on_message(serde_json::json!({"id": id, "result":
                    {"provider": "codex", "model": model, "source": "app"}}));
                cx.notify();
                id
            });
            assert!(id.is_u64());
        }
        assert!(store.read_with(cx, |s, _| s.reserve.model.as_deref() == Some("smart")));

        // Sem o canal privado as pílulas não enviam nada.
        store.update(cx, |s, cx| {
            s.ui_privileged = false;
            cx.notify();
        });
        click(cx, "reserve-provider-none");
        assert!(store.update(cx, |s, _| s.take_sent_messages().is_empty()));
    }

    #[gpui::test]
    fn official_browser_card_offers_download_until_installed(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell.open_settings(cx);
            shell.set_settings_section(SettingsSection::Plugins, cx);
            shell.store.clone()
        });
        let mut plugin = OfficialPlugin {
            id: "browser".into(),
            name: "Navegador".into(),
            supported: true,
            ..OfficialPlugin::default()
        };
        for installed in [false, true] {
            plugin.installed = installed;
            if installed {
                plugin.engine = "chrome".into();
                plugin.engines = vec!["chrome".into(), "obscura".into()];
                plugin.enabled_engines = plugin.engines.clone();
                plugin.enabled = true;
            }
            store.update(cx, |s, cx| {
                s.official = vec![plugin.clone()];
                cx.notify();
            });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("off-install").is_some(), !installed);
            assert_eq!(cx.debug_bounds("off-remove").is_some(), installed);
        }
    }

    #[gpui::test]
    fn tabbar_exposes_drag_region_and_min_gap_with_many_tabs(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, _| shell.store.clone());
        store.update(cx, |s, cx| {
            for i in 0..12 {
                s.threads.push(flux_protocol::Thread {
                    id: format!("drag-t-{i}"),
                    workspace_id: "test".into(),
                    provider_id: "test".into(),
                    title: format!("Conversa longa {i} para lotar a barra"),
                    mode: "ask".into(),
                    state: flux_protocol::AgentState::Idle,
                });
            }
            cx.notify();
        });
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(600.)));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let root = cx.debug_bounds("tabbar-root");
        let gap = cx.debug_bounds("tabbar-drag-gap");
        let plus = cx.debug_bounds("new-tab");
        eprintln!("tabbar_root={root:?} tabbar_drag_gap={gap:?} new_tab={plus:?}");
        assert!(
            root.is_some(),
            "barra padrão precisa expor tabbar-root para arraste em todo espaço vazio"
        );
        let gap = gap.expect("faixa mínima tabbar-drag-gap precisa existir mesmo com 12 abas");
        assert!(
            gap.size.width >= gpui::px(32.),
            "faixa mínima de arraste muito estreita: {:?}",
            gap.size.width
        );

        // Clique simples no vazio da barra arma no mouse_down e desarma no mouse_up
        // (inclusive quando a soltura ocorre fora da faixa de 48px) sem acionar
        // start_window_move() (que daria panic no TestWindow).
        cx.simulate_mouse_down(
            gap.center(),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        let armed_on_gap = shell.read_with(cx, |s, _| s.tabbar_move_armed);
        eprintln!("tabbar_move_armed após mouse_down em gap: {armed_on_gap}");
        assert!(
            armed_on_gap,
            "mouse_down em espaço vazio deve armar o arraste da janela"
        );
        cx.simulate_mouse_up(
            gpui::point(gap.center().x, gpui::px(220.)),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        let armed_after_up_outside = shell.read_with(cx, |s, _| s.tabbar_move_armed);
        eprintln!("tabbar_move_armed após mouse_up fora da barra: {armed_after_up_outside}");
        assert!(
            !armed_after_up_outside,
            "mouse_up fora da faixa de 48px deve desarmar o arraste sem mover a janela"
        );

        // Clique em controles da barra NÃO deve armar arraste da janela.
        for control in ["new-tab", "drag-tabbar-region"] {
            let bounds = cx.debug_bounds(control).expect(control);
            cx.simulate_mouse_down(
                bounds.center(),
                gpui::MouseButton::Left,
                gpui::Modifiers::default(),
            );
            let armed = shell.read_with(cx, |s, _| s.tabbar_move_armed);
            eprintln!("tabbar_move_armed em {control}: {armed}");
            assert!(
                !armed,
                "controle {control} não pode armar movimento da janela"
            );
            cx.simulate_mouse_up(
                bounds.center(),
                gpui::MouseButton::Left,
                gpui::Modifiers::default(),
            );
        }

        // Mesmo em janela estreita (640px) com 12 abas, a faixa fora do overflow_hidden permanece 32px.
        cx.simulate_resize(gpui::size(gpui::px(640.), gpui::px(480.)));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let narrow_gap = cx
            .debug_bounds("tabbar-drag-gap")
            .expect("tabbar-drag-gap em janela estreita");
        eprintln!("tabbar_drag_gap em 640px: {narrow_gap:?}");
        assert!(
            narrow_gap.size.width >= gpui::px(32.),
            "tabbar-drag-gap foi cortada em janela estreita: {:?}",
            narrow_gap.size.width
        );
    }

    #[test]
    fn usage_em_uso_matches_exact_provider_id_only() {
        use super::is_active_usage_provider;
        assert!(is_active_usage_provider("codex-work", Some("codex-work")));
        assert!(!is_active_usage_provider("codex", Some("codex-work")));
        assert!(!is_active_usage_provider("codex-work", Some("codex")));
        assert!(!is_active_usage_provider("codex", None));
        assert!(!is_active_usage_provider("antigravity-extra", None));
    }

    #[test]
    fn usage_context_only_still_reports_unavailable_quota() {
        use super::has_quota_windows;
        let context_only = vec![flux_protocol::UsageWindow {
            label: "Contexto ativo".into(),
            used_percent: Some(30.0),
            detail: "30k/100k".into(),
        }];
        assert!(!has_quota_windows(&[]));
        assert!(!has_quota_windows(&context_only));

        let with_quota = vec![
            flux_protocol::UsageWindow {
                label: "Janela 5h".into(),
                used_percent: Some(25.0),
                detail: "75% restante".into(),
            },
            context_only[0].clone(),
        ];
        assert!(has_quota_windows(&with_quota));
    }

    #[gpui::test]
    fn editor_preserves_drafts_handles_conflict_and_guards_window_close(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::state::{DraftStatus, FileConflict};
        use flux_protocol::{FileContent, FileWriteResult, Project, Workspace};

        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell.right_panel_modes.insert("p1".into(), "files".into());
            shell.open_review(cx);
            shell.review_animate = false;
            shell.store.clone()
        });

        // Estado limpo permite fechar a janela sem modal.
        let clean_close = cx.update(|window, app| {
            shell.update(app, |shell, cx| shell.on_window_should_close(window, cx))
        });
        assert!(clean_close);

        // Cadastra dois workspaces e abre um arquivo editável no primeiro.
        store.update(cx, |s, cx| {
            s.projects = vec![
                Project {
                    id: "p1".into(),
                    name: "proj-1".into(),
                    root_path: "/tmp/p1".into(),
                },
                Project {
                    id: "p2".into(),
                    name: "proj-2".into(),
                    root_path: "/tmp/p2".into(),
                },
            ];
            s.workspaces = vec![
                Workspace {
                    id: "ws1".into(),
                    project_id: "p1".into(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    path: "/tmp/p1".into(),
                    is_worktree: false,
                },
                Workspace {
                    id: "ws2".into(),
                    project_id: "p2".into(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    path: "/tmp/p2".into(),
                    is_worktree: false,
                },
            ];
            s.workspace = Some("ws1".into());
            s.ws_files = std::sync::Arc::new(vec!["src/main.rs".into()]);
            s.selected_files.insert("ws1".into(), "src/main.rs".into());
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(std::sync::Arc::new(FileContent {
                path: "src/main.rs".into(),
                content: "fn main() {}\n".into(),
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some("v1".into()),
                readonly_reason: None,
            }));
            s.update_draft(
                "ws1",
                "src/main.rs",
                "fn main() { println!(\"oi\"); }\n".into(),
            );
            cx.notify();
        });
        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("editor-banner-unsaved").is_some());
        assert!(cx.debug_bounds("rev-file-editor-wrap").is_some());

        // Fechar e reabrir painel direito preserva o rascunho.
        shell.update(cx, |shell, cx| {
            shell.review_open = false;
            shell.review_closing = false;
            shell.review_animate = false;
            cx.notify();
        });
        assert!(store.read_with(cx, |s, _| s.has_unsaved_drafts()));
        shell.update(cx, |shell, cx| {
            shell.open_review(cx);
            shell.review_animate = false;
            cx.notify();
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("editor-banner-unsaved").is_some());

        // Alternar projeto e fechar/reabrir painel preserva o rascunho.
        store.update(cx, |s, cx| {
            s.select_workspace(Some("ws2".into()), cx);
        });
        assert!(store.read_with(cx, |s, _| s.has_unsaved_drafts()));
        store.update(cx, |s, cx| {
            s.select_workspace(Some("ws1".into()), cx);
        });
        assert_eq!(
            store.read_with(cx, |s, _| s
                .draft_for("ws1", "src/main.rs")
                .map(|d| d.content.clone())),
            Some("fn main() { println!(\"oi\"); }\n".into())
        );

        // Conflito externo preserva o rascunho e exibe banner com Recarregar e Salvar como novo arquivo.
        store.update(cx, |s, cx| {
            if let Some(d) = s.file_drafts.get_mut(&("ws1".into(), "src/main.rs".into())) {
                d.status = DraftStatus::Conflict;
                d.conflict = Some(FileConflict {
                    reason: "O arquivo mudou no disco.".into(),
                    actual_version: Some("v2".into()),
                    disk_content: Some("fn main() { /* externo */ }\n".into()),
                    disk_truncated: false,
                    disk_binary: false,
                    disk_utf8_valid: true,
                });
                d.show_diff = true;
            }
            cx.notify();
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("editor-banner-conflict").is_some());
        assert!(cx.debug_bounds("editor-reload-btn").is_some());
        assert!(cx.debug_bounds("editor-save-as-btn").is_some());
        assert!(cx.debug_bounds("editor-conflict-diff").is_some());

        // Clicar em "Salvar como novo arquivo" abre formulário inline e preserva rascunho.
        let save_as_btn = cx.debug_bounds("editor-save-as-btn").unwrap();
        cx.simulate_click(save_as_btn.center(), gpui::Modifiers::default());
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("editor-save-as-bar").is_some());
        assert_eq!(
            store.read_with(cx, |s, _| s
                .draft_for("ws1", "src/main.rs")
                .map(|d| d.content.clone())),
            Some("fn main() { println!(\"oi\"); }\n".into())
        );

        // Fechar janela com conflito abre o modal com Cancelar, Descartar e Salvar.
        let dirty_close = cx.update(|window, app| {
            shell.update(app, |shell, cx| shell.on_window_should_close(window, cx))
        });
        assert!(!dirty_close);
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("close-unsaved-cancel").is_some());
        assert!(cx.debug_bounds("close-unsaved-discard").is_some());
        assert!(cx.debug_bounds("close-unsaved-save").is_some());

        // Cancelar mantém janela aberta e preserva o rascunho.
        let cancel = cx.debug_bounds("close-unsaved-cancel").unwrap();
        cx.simulate_click(cancel.center(), gpui::Modifiers::default());
        assert!(store.read_with(cx, |s, _| s.has_unsaved_drafts()));
        assert!(!shell.read_with(cx, |s, _| s.close_modal_open));

        // Salvar durante conflito não fecha nem sobrescreve.
        let can_close = store.update(cx, |s, _| s.begin_close_save());
        assert!(!can_close);
        assert!(store.read_with(cx, |s, _| s.close_focus_target.is_some()));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(store.read_with(cx, |s, _| s.close_focus_target.is_none()));
        assert!(shell.read_with(cx, |s, _| s.review_open));

        // Salvar com edição concorrente em voo preserva o texto mais recente como não salvo.
        store.update(cx, |s, _| {
            s.connected = true;
            s.ui_privileged = true;
            s.discard_draft("ws1", "src/main.rs");
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(std::sync::Arc::new(FileContent {
                path: "src/main.rs".into(),
                content: "base\n".into(),
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some("v1".into()),
                readonly_reason: None,
            }));
            s.update_draft("ws1", "src/main.rs", "primeira\n".into());
            let save_id = s.save_draft("ws1", "src/main.rs").unwrap();
            s.update_draft("ws1", "src/main.rs", "segunda\n".into());
            s.apply_file_write_result(
                "ws1".into(),
                "src/main.rs".into(),
                "src/main.rs".into(),
                save_id,
                false,
                FileWriteResult::Saved {
                    path: "src/main.rs".into(),
                    version: "v2".into(),
                },
            );
            let d = s.draft_for("ws1", "src/main.rs").unwrap();
            assert_eq!(d.base_version, "v2");
            assert_eq!(d.content, "segunda\n");
            assert_eq!(d.status, DraftStatus::Unsaved);
        });

        // Arquivos truncados (>512 KiB), binários, UTF-8 inválidos ou somente leitura não abrem o editor editável.
        for (path, fc, expect_readonly) in [
            (
                "big.txt",
                FileContent {
                    path: "big.txt".into(),
                    content: "linha\n".into(),
                    truncated: true,
                    binary: false,
                    utf8_valid: true,
                    version: None,
                    readonly_reason: None,
                },
                true,
            ),
            (
                "bin.dat",
                FileContent {
                    path: "bin.dat".into(),
                    content: String::new(),
                    truncated: false,
                    binary: true,
                    utf8_valid: true,
                    version: None,
                    readonly_reason: None,
                },
                false,
            ),
            (
                "latin.txt",
                FileContent {
                    path: "latin.txt".into(),
                    content: "".into(),
                    truncated: false,
                    binary: false,
                    utf8_valid: false,
                    version: None,
                    readonly_reason: None,
                },
                true,
            ),
            (
                "ro.txt",
                FileContent {
                    path: "ro.txt".into(),
                    content: "fixo\n".into(),
                    truncated: false,
                    binary: false,
                    utf8_valid: true,
                    version: None,
                    readonly_reason: Some("Arquivo somente leitura.".into()),
                },
                true,
            ),
        ] {
            store.update(cx, |s, cx| {
                s.discard_draft("ws1", "src/main.rs");
                s.selected_files.insert("ws1".into(), path.into());
                s.ws_file_ws = Some("ws1".into());
                s.ws_file = Some(std::sync::Arc::new(fc));
                cx.notify();
            });
            for _ in 0..3 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            assert!(
                cx.debug_bounds("rev-file-editor-wrap").is_none(),
                "{path} não deve abrir editor editável"
            );
            assert_eq!(
                cx.debug_bounds("rev-file-readonly").is_some(),
                expect_readonly,
                "{path} readonly inesperado"
            );
        }

        // Voltar a arquivo editável + validar Ctrl+S fora do foco e Esc durante close_pending.
        store.update(cx, |s, cx| {
            s.selected_files.insert("ws1".into(), "src/main.rs".into());
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(std::sync::Arc::new(FileContent {
                path: "src/main.rs".into(),
                content: "base\n".into(),
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some("v1".into()),
                readonly_reason: None,
            }));
            s.update_draft("ws1", "src/main.rs", "descartar\n".into());
            cx.notify();
        });
        // Ctrl+Shift+S ou Ctrl+S sem foco no editor não dispara save.
        let win = cx.windows()[0];
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("ctrl-shift-s").unwrap());
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("ctrl-s").unwrap());
        assert!(!store.read_with(cx, |s, _| s.draft_for("ws1", "src/main.rs").unwrap().saving));

        let blocked = cx.update(|window, app| {
            shell.update(app, |shell, cx| shell.on_window_should_close(window, cx))
        });
        assert!(!blocked);
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        // Durante close_pending, Esc NÃO pode fechar o modal.
        store.update(cx, |s, _| s.close_pending = true);
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
        assert!(shell.read_with(cx, |s, _| s.close_modal_open));
        store.update(cx, |s, _| s.close_pending = false);

        let discard = cx.debug_bounds("close-unsaved-discard").unwrap();
        cx.simulate_click(discard.center(), gpui::Modifiers::default());
        assert!(!store.read_with(cx, |s, _| s.has_unsaved_drafts()));
        assert!(shell.read_with(cx, |s, _| s.allow_window_close));
    }

    #[gpui::test]
    fn editor_focus_blocks_pty_modal_captures_keys_and_orphaned_drafts_recover(
        cx: &mut gpui::TestAppContext,
    ) {
        use flux_protocol::{FileContent, Project, Workspace};

        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell.right_panel_modes.insert("p1".into(), "files".into());
            shell.open_review(cx);
            shell.review_animate = false;
            shell.store.clone()
        });
        let win = cx.windows()[0];

        store.update(cx, |s, cx| {
            s.connected = true;
            s.ui_privileged = true;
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
            s.focused = Some("term-1".into());
            s.screens
                .insert("term-1".into(), crate::state::Screen::default());
            s.selected_files.insert("ws1".into(), "src/main.rs".into());
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(std::sync::Arc::new(FileContent {
                path: "src/main.rs".into(),
                content: "fn main() {}\n".into(),
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some("v1".into()),
                readonly_reason: None,
            }));
            s.update_draft("ws1", "src/main.rs", "rascunho\n".into());
            cx.notify();
        });
        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }

        // 1) Foco nos 3 campos (editor, save_as, busca) NÃO encaminha para PTY nem responde `pending_questions`.
        store.update(cx, |s, _| {
            s.pending_questions.insert(
                "term-1".into(),
                flux_protocol::QuestionRequest {
                    request_id: "q1".into(),
                    thread_id: "term-1".into(),
                    questions: vec![flux_protocol::QuestionSpec {
                        question: "Prosseguir?".into(),
                        options: vec!["Sim".into(), "Não".into()],
                        multi_select: false,
                    }],
                },
            );
            let _ = s.take_sent_messages();
        });
        for _ in 0..2 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        for field in 0..3 {
            cx.update(|window, app| {
                use gpui_kit::Focusable;
                shell.update(app, |shell, cx| {
                    let fh = match field {
                        0 => shell.file_editor.read(cx).focus_handle(cx),
                        1 => {
                            shell.open_save_as("ws1", "src/main.rs", window, cx);
                            shell.save_as_input.read(cx).focus_handle(cx)
                        }
                        _ => shell.file_search.read(cx).focus_handle(cx),
                    };
                    window.focus(&fh, cx);
                    assert!(shell.editor_input_focused(window, cx));
                });
            });
            for k in ["1", "down", "up", "enter", "a"] {
                cx.dispatch_keystroke(win, gpui::Keystroke::parse(k).unwrap());
            }
            let sent = store.read_with(cx, |s, _| s.take_sent_messages());
            assert!(
                !sent.iter().any(|m| m["method"] == "terminal.input"),
                "campo {field} vazou terminal.input: {sent:?}"
            );
            assert!(
                !sent.iter().any(|m| m["method"] == "acp.answer_question"),
                "campo {field} vazou acp.answer_question: {sent:?}"
            );
            assert!(store.read_with(cx, |s, _| s.pending_questions.contains_key("term-1")));
            if field == 1 {
                // Fecha save_as para o próximo campo.
                cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
                assert!(store.read_with(cx, |s, _| s.pending_questions.contains_key("term-1")));
            }
        }

        // Controle positivo: com o terminal focado (`shell.focus`), tecla `a` emite `terminal.input`.
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.focus.focus(window, cx);
            });
        });
        let _ = store.read_with(cx, |s, _| s.take_sent_messages());
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("a").unwrap());
        let pty_sent = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(
            pty_sent.iter().any(|m| m["method"] == "terminal.input"),
            "controle positivo falhou: terminal focado não emitiu terminal.input: {pty_sent:?}"
        );

        // 2) Esc prioriza modal superior (`palette_open`) ANTES de `save_as`.
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.open_save_as("ws1", "src/main.rs", window, cx);
                shell.palette_open = true;
                shell.palette_closing = false;
            });
        });
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
        assert!(shell.read_with(cx, |s, _| s.palette_closing || !s.palette_open));
        assert!(shell.read_with(cx, |s, _| s.save_as_target.is_some()));

        // Esc em save_as enquanto `saving == true` não fecha o formulário.
        shell.update(cx, |shell, cx| {
            shell.palette_open = false;
            shell.palette_closing = false;
            shell.store.update(cx, |s, _| {
                if let Some(d) = s.file_drafts.get_mut(&("ws1".into(), "src/main.rs".into())) {
                    d.saving = true;
                }
            });
        });
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
        assert!(shell.read_with(cx, |s, _| s.save_as_target.is_some()));
        store.update(cx, |s, _| {
            if let Some(d) = s.file_drafts.get_mut(&("ws1".into(), "src/main.rs".into())) {
                d.saving = false;
            }
        });

        // 3) Abrir modal captura foco e bloqueia mutação do editor por keybindings (mesmo com editor antes focado).
        let before_editor = shell.read_with(cx, |s, cx| s.file_editor.read(cx).value().to_string());
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                let blocked = shell.on_window_should_close(window, cx);
                assert!(!blocked);
                assert!(shell.close_modal_focus.is_focused(window));
            });
        });
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("x").unwrap());
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("backspace").unwrap());
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("ctrl-s").unwrap());
        let after_editor = shell.read_with(cx, |s, cx| s.file_editor.read(cx).value().to_string());
        assert_eq!(before_editor, after_editor);
        assert!(shell.read_with(cx, |s, _| s.close_modal_open));
        assert!(!store.read_with(cx, |s, _| s.draft_for("ws1", "src/main.rs").unwrap().saving));

        // Fecha modal para testar descarte offline + recuperação de rascunho órfão.
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
        assert!(!shell.read_with(cx, |s, _| s.close_modal_open));

        // 4) Descartar offline restaura `base_content` no `ws_file`.
        store.update(cx, |s, _| {
            s.connected = false;
            s.ws_file = None;
            s.discard_draft("ws1", "src/main.rs");
            assert_eq!(
                s.ws_file.as_ref().map(|f| f.content.as_str()),
                Some("fn main() {}\n")
            );
            // Recria rascunho para testar recuperação órfã.
            s.connected = true;
            s.update_draft("ws1", "src/main.rs", "orfao\n".into());
        });

        // 5) Remoção externa do workspace preserva rascunho órfão, bloqueia `begin_close_save` e não seleciona workspace fantasma.
        store.update(cx, |s, cx| {
            s.workspaces.clear();
            let _ = s.take_sent_messages();
            assert!(!s.begin_close_save());
            assert!(s.open_orphan_recovery);
            assert!(s.close_focus_target.is_none());
            let sent = s.take_sent_messages();
            assert!(
                !sent.iter().any(|m| m["method"] == "workspace.file_write"),
                "não deve enviar escrita para workspace órfão: {sent:?}"
            );
            cx.notify();
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert_eq!(store.read_with(cx, |s, _| s.orphaned_drafts().len()), 1);
        assert!(cx.debug_bounds("editor-orphaned-drafts").is_some());
        assert!(cx.debug_bounds("orphan-copy-0").is_some());
        assert!(cx.debug_bounds("orphan-export-0").is_some());
        assert!(cx.debug_bounds("orphan-discard-0").is_some());
    }

    #[gpui::test]
    fn right_panel_picker_and_per_project_persistence(cx: &mut gpui::TestAppContext) {
        use flux_protocol::{Project, Workspace};

        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell.right_panel_modes.clear();
            shell.open_review(cx);
            shell.review_animate = false;
            shell.store.clone()
        });
        store.update(cx, |s, cx| {
            s.projects = vec![
                Project {
                    id: "p1".into(),
                    name: "proj-1".into(),
                    root_path: "/tmp/p1".into(),
                },
                Project {
                    id: "p2".into(),
                    name: "proj-2".into(),
                    root_path: "/tmp/p2".into(),
                },
            ];
            s.workspaces = vec![
                Workspace {
                    id: "ws1".into(),
                    project_id: "p1".into(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    path: "/tmp/p1".into(),
                    is_worktree: false,
                },
                Workspace {
                    id: "ws2".into(),
                    project_id: "p2".into(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    path: "/tmp/p2".into(),
                    is_worktree: false,
                },
            ];
            s.workspace = Some("ws1".into());
            cx.notify();
        });
        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        // Primeira abertura do projeto p1 mostra a escolha inicial.
        assert!(cx.debug_bounds("rp-picker").is_some());
        assert!(cx.debug_bounds("rp-pick-files").is_some());
        assert!(cx.debug_bounds("rp-pick-browser").is_some());
        assert!(cx.debug_bounds("rp-pick-terminal").is_some());

        // Escolher Arquivos persiste para p1.
        let pick_files = cx.debug_bounds("rp-pick-files").unwrap();
        cx.simulate_click(pick_files.center(), gpui::Modifiers::default());
        for _ in 0..2 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert_eq!(
            shell.read_with(cx, |s, _| s.right_panel_modes.get("p1").cloned()),
            Some("files".into())
        );
        assert!(cx.debug_bounds("rp-picker").is_none());

        // Projeto p2 ainda não escolheu -> mostra picker.
        store.update(cx, |s, cx| s.select_workspace(Some("ws2".into()), cx));
        for _ in 0..2 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("rp-picker").is_some());

        // Escolher Terminal para p2.
        let pick_term = cx.debug_bounds("rp-pick-terminal").unwrap();
        cx.simulate_click(pick_term.center(), gpui::Modifiers::default());
        for _ in 0..2 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert_eq!(
            shell.read_with(cx, |s, _| s.right_panel_modes.get("p2").cloned()),
            Some("terminal".into())
        );

        // Voltar para p1 restaura Arquivos; fechar e reabrir mantém Arquivos.
        store.update(cx, |s, cx| s.select_workspace(Some("ws1".into()), cx));
        for _ in 0..2 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert_eq!(
            shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
            super::RightPanelMode::Files
        );
        shell.update(cx, |shell, cx| {
            shell.review_open = false;
            shell.review_closing = false;
            shell.open_review(cx);
            shell.review_animate = false;
        });
        assert_eq!(
            shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
            super::RightPanelMode::Files
        );

        // Reabrir picker pelo ícone grid não apaga a preferência salva de p1.
        let grid = cx.debug_bounds("rp-mode-picker").unwrap();
        cx.simulate_click(grid.center(), gpui::Modifiers::default());
        for _ in 0..2 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("rp-picker").is_some());
        assert_eq!(
            shell.read_with(cx, |s, _| s.right_panel_modes.get("p1").cloned()),
            Some("files".into())
        );
    }

    #[gpui::test]
    fn sidebar_trash_asks_before_removing_project(cx: &mut gpui::TestAppContext) {
        use flux_protocol::{Project, Workspace};

        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.read_with(cx, |shell, _| shell.store.clone());
        store.update(cx, |s, cx| {
            s.connected = true;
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
            let _ = s.take_sent_messages();
            cx.notify();
        });
        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
        cx.run_until_parked();

        let trash = cx
            .debug_bounds("rm-project-p1")
            .expect("lixeira na linha do projeto");
        cx.simulate_mouse_move(trash.center(), None, gpui::Modifiers::default());
        cx.simulate_click(trash.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        let sent = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(
            !sent.iter().any(|m| m["method"] == "project.remove"),
            "{sent:?}"
        );

        let ok = cx.debug_bounds("confirm-ok").expect("modal de confirmação");
        cx.simulate_click(ok.center(), gpui::Modifiers::default());
        let sent = store.read_with(cx, |s, _| s.take_sent_messages());
        let remove = sent
            .iter()
            .find(|m| m["method"] == "project.remove")
            .expect("deveria pedir a remoção ao daemon");
        assert_eq!(remove["params"]["project_id"], "p1");
        assert_eq!(remove["params"]["force"], true);
        assert_eq!(remove["params"]["delete_credentials"], false);
    }

    #[gpui::test]
    fn dragging_on_terminal_selects_and_copies(cx: &mut gpui::TestAppContext) {
        use crate::state::Store;
        use gpui::{
            AppContext as _, Context, IntoElement, Modifiers, MouseButton, ParentElement as _,
            Styled as _, point, px,
        };

        struct Only(gpui::Entity<Store>);
        impl gpui::Render for Only {
            fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui::div()
                    .size_full()
                    .child(crate::blocks::terminal::terminal(
                        self.0.clone(),
                        "t1".into(),
                        crate::theme::DARK,
                        true,
                    ))
            }
        }

        cx.update(gpui_kit::init);
        let store = cx.new(Store::new);
        store.update(cx, |s, _| {
            s.connected = true;
            s.screens.insert("t1".into(), Default::default());
        });
        let inner = store.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Only(inner));
        cx.run_until_parked();
        store.read_with(cx, |s, _| s.take_sent_messages());

        let none = Modifiers::default();
        cx.simulate_mouse_down(point(px(1.), px(1.)), MouseButton::Left, none);
        cx.simulate_mouse_move(point(px(60.), px(30.)), MouseButton::Left, none);
        cx.simulate_mouse_up(point(px(60.), px(30.)), MouseButton::Left, none);

        let sent = store.read_with(cx, |s, _| s.take_sent_messages());
        let methods: Vec<_> = sent.iter().map(|m| m["method"].as_str().unwrap()).collect();
        assert_eq!(
            methods,
            ["terminal.select", "terminal.select", "terminal.selection"]
        );
        assert_eq!(sent[0]["params"]["clicks"], 1);
        assert_eq!(sent[1]["params"]["row"], 1);
        assert!(sent[1]["params"]["clicks"].is_null());
    }

    #[gpui::test]
    fn changes_card_starts_minimized_and_remembers_the_choice(cx: &mut gpui::TestAppContext) {
        let path = std::env::temp_dir().join(format!("flux-card-{}.json", std::process::id()));
        cx.update(gpui_kit::init);
        crate::prefs::with_test_path(path.clone(), || {
            let (shell, cx) = cx.add_window_view(Shell::new);
            assert!(!shell.read_with(cx, |s, _| s.prefs.diff_card_open));

            shell.update(cx, |s, cx| s.toggle_diff_card_minimized(cx));
            assert!(crate::prefs::UiPrefs::load().diff_card_open);

            let (reopened, cx) = cx.add_window_view(Shell::new);
            assert!(reopened.read_with(cx, |s, _| s.prefs.diff_card_open));
        });
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn right_panel_browser_unavailable_shows_settings_action_without_assuming_install(
        cx: &mut gpui::TestAppContext,
    ) {
        use flux_protocol::{Project, Workspace};

        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell
                .right_panel_modes
                .insert("p1".into(), "browser".into());
            shell.open_review(cx);
            shell.review_animate = false;
            shell.store.clone()
        });
        store.update(cx, |s, cx| {
            s.connected = true;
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
            s.official = vec![OfficialPlugin {
                id: "browser".into(),
                name: "Navegador".into(),
                installed: true,
                engines: vec!["chrome".into()],
                enabled_engines: vec![],
                ..OfficialPlugin::default()
            }];
            let _ = s.take_sent_messages();
            cx.notify();
        });
        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let sent = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(
            !sent
                .iter()
                .any(|m| m["method"] == "browser.watch" || m["method"] == "official.install"),
            "não deve assumir instalação nem chamar browser.watch/official.install: {sent:?}"
        );
        assert!(cx.debug_bounds("browser-panel").is_some());
        assert!(cx.debug_bounds("br-open-settings").is_some());
        assert!(cx.debug_bounds("br-retry-official").is_some());

        // Verificar novamente dispara apenas official.list.
        let retry = cx.debug_bounds("br-retry-official").unwrap();
        cx.simulate_click(retry.center(), gpui::Modifiers::default());
        let retry_sent = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(retry_sent.iter().any(|m| m["method"] == "official.list"));

        // Abrir Configurações vai direto para a seção Plugins.
        let open_cfg = cx.debug_bounds("br-open-settings").unwrap();
        cx.simulate_click(open_cfg.center(), gpui::Modifiers::default());
        assert!(shell.read_with(cx, |s, _| s.settings_open));
        assert!(shell.read_with(cx, |s, _| s.settings_section == SettingsSection::Plugins));
    }

    #[gpui::test]
    fn right_panel_switch_close_reconnect_preserve_drafts_browser_and_pty(
        cx: &mut gpui::TestAppContext,
    ) {
        use flux_protocol::{FileContent, PluginBlockInstance, Project, TerminalInfo, Workspace};

        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, cx| {
            shell.right_panel_modes.insert("p1".into(), "files".into());
            shell.open_review(cx);
            shell.review_animate = false;
            shell.store.clone()
        });
        let win = cx.windows()[0];

        store.update(cx, |s, cx| {
            s.connected = true;
            s.ui_privileged = true;
            s.terminals_loaded = true;
            s.projects = vec![
                Project {
                    id: "p1".into(),
                    name: "p1".into(),
                    root_path: "/tmp/p1".into(),
                },
                Project {
                    id: "p2".into(),
                    name: "p2".into(),
                    root_path: "/tmp/p2".into(),
                },
            ];
            s.workspaces = vec![
                Workspace {
                    id: "ws1".into(),
                    project_id: "p1".into(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    path: "/tmp/p1".into(),
                    is_worktree: false,
                },
                Workspace {
                    id: "ws2".into(),
                    project_id: "p2".into(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    path: "/tmp/p2".into(),
                    is_worktree: false,
                },
            ];
            s.workspace = Some("ws1".into());
            s.official = vec![OfficialPlugin {
                id: "browser".into(),
                name: "Navegador".into(),
                installed: true,
                enabled: true,
                engine: "chrome".into(),
                engines: vec!["chrome".into()],
                enabled_engines: vec!["chrome".into()],
                ..OfficialPlugin::default()
            }];
            s.selected_files.insert("ws1".into(), "src/main.rs".into());
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(std::sync::Arc::new(FileContent {
                path: "src/main.rs".into(),
                content: "fn main() {}\n".into(),
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some("v1".into()),
                readonly_reason: None,
            }));
            s.update_draft("ws1", "src/main.rs", "rascunho preservado\n".into());
            s.terminals.push(TerminalInfo {
                id: "sid-term-1".into(),
                workspace_id: Some("ws1".into()),
                title: "zsh".into(),
                cwd: "/tmp/p1".into(),
                state: flux_protocol::AgentState::Idle,
                message: None,
                exit_code: None,
            });
            s.sidebar_terminals
                .insert("ws1".into(), "sid-term-1".into());
            // Terminal principal e pergunta pendente para testar isolamento de foco.
            s.terminals.push(TerminalInfo {
                id: "main-term-1".into(),
                workspace_id: Some("ws1".into()),
                title: "main".into(),
                cwd: "/tmp/p1".into(),
                state: flux_protocol::AgentState::Idle,
                message: None,
                exit_code: None,
            });
            s.focused = Some("main-term-1".into());
            s.screens
                .insert("main-term-1".into(), crate::state::Screen::default());
            s.pending_questions.insert(
                "main-term-1".into(),
                flux_protocol::QuestionRequest {
                    request_id: "q-side".into(),
                    thread_id: "main-term-1".into(),
                    questions: vec![flux_protocol::QuestionSpec {
                        question: "Confirma?".into(),
                        options: vec!["Sim".into(), "Não".into()],
                        multi_select: false,
                    }],
                },
            );
            let _ = s.take_sent_messages();
            cx.notify();
        });
        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        // Terminal lateral não aparece na barra de abas principal.
        assert!(store.read_with(cx, |s, _| {
            !s.all_tabs().iter().any(|t| t.id == "sid-term-1")
        }));

        // Alternar para Navegador ativa browser.watch e preserva rascunho.
        let br_btn = cx.debug_bounds("rp-mode-browser").unwrap();
        cx.simulate_click(br_btn.center(), gpui::Modifiers::default());
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(store.read_with(cx, |s, _| s.browser.open));
        store.update(cx, |s, _| s.browser.url = "http://localhost:5173".into());
        assert_eq!(
            store.read_with(cx, |s, _| s
                .draft_for("ws1", "src/main.rs")
                .map(|d| d.content.clone())),
            Some("rascunho preservado\n".into())
        );

        // Alternar para Terminal pausa transmissão (browser.unwatch) preservando URL/sessão,
        // e anexa PTY existente sem criar outro.
        assert!(store.read_with(cx, |s, _| s.is_browser_watching()));
        let _ = store.read_with(cx, |s, _| s.take_sent_messages());
        let term_btn = cx.debug_bounds("rp-mode-terminal").unwrap();
        cx.simulate_click(term_btn.center(), gpui::Modifiers::default());
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let sent_to_term = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(
            sent_to_term
                .iter()
                .any(|m| m["method"] == "terminal.attach" && m["params"]["id"] == "sid-term-1")
        );
        assert!(
            !sent_to_term
                .iter()
                .any(|m| m["method"] == "terminal.create")
        );
        assert!(
            sent_to_term
                .iter()
                .any(|m| m["method"] == "browser.unwatch")
        );
        assert!(store.read_with(cx, |s, _| !s.is_browser_watching()
            && s.browser.open
            && s.browser.url == "http://localhost:5173"));

        // Com foco no terminal lateral, teclas vão ao PTY lateral e não ao principal nem às perguntas.
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                window.focus(&shell.sidebar_terminal_focus, cx);
            });
        });
        for k in ["1", "down", "enter", "a"] {
            cx.dispatch_keystroke(win, gpui::Keystroke::parse(k).unwrap());
        }
        let key_sent = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(
            key_sent
                .iter()
                .any(|m| m["method"] == "terminal.input" && m["params"]["id"] == "sid-term-1"),
            "esperado input no terminal lateral: {key_sent:?}"
        );
        assert!(
            !key_sent
                .iter()
                .any(|m| m["method"] == "terminal.input" && m["params"]["id"] == "main-term-1")
        );
        assert!(
            !key_sent
                .iter()
                .any(|m| m["method"] == "acp.answer_question")
        );

        // Alternar para Arquivos destaca (detach) sem matar (kill) o PTY nem perder a sessão do navegador.
        let files_btn = cx.debug_bounds("rp-mode-files").unwrap();
        cx.simulate_click(files_btn.center(), gpui::Modifiers::default());
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let sent_to_files = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(
            sent_to_files
                .iter()
                .any(|m| m["method"] == "terminal.detach" && m["params"]["id"] == "sid-term-1")
        );
        assert!(!sent_to_files.iter().any(|m| m["method"] == "terminal.kill"));
        assert!(store.read_with(cx, |s, _| !s.is_browser_watching() && s.browser.open));
        assert!(cx.debug_bounds("editor-banner-unsaved").is_some());

        // Voltar para Navegador reativa browser.watch com a URL preservada.
        let _ = store.read_with(cx, |s, _| s.take_sent_messages());
        let br_btn2 = cx.debug_bounds("rp-mode-browser").unwrap();
        cx.simulate_click(br_btn2.center(), gpui::Modifiers::default());
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let sent_back_br = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(sent_back_br.iter().any(|m| m["method"] == "browser.watch"));
        assert!(store.read_with(cx, |s, _| s.is_browser_watching()
            && s.browser.url == "http://localhost:5173"));
        let files_btn2 = cx.debug_bounds("rp-mode-files").unwrap();
        cx.simulate_click(files_btn2.center(), gpui::Modifiers::default());
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }

        // Plugin posicionado à direita convive com o painel e Ctrl+B traz o painel de volta sem fechar o plugin.
        store.update(cx, |s, cx| {
            s.plugin_blocks.push(PluginBlockInstance {
                id: "blk-right-1".into(),
                plugin_id: "uso".into(),
                block_id: "painel".into(),
                title: "Uso & TPS".into(),
                workspace_id: Some("ws1".into()),
                kind: "ui".into(),
                terminal_id: None,
                root: None,
            });
            s.dock_active
                .insert(crate::state::dock::Place::Right, "blk-right-1".into());
            cx.notify();
        });
        shell.update(cx, |shell, cx| shell.toggle_review(cx));
        assert!(store.read_with(cx, |s, _| {
            !s.dock_active
                .contains_key(&crate::state::dock::Place::Right)
        }));
        assert!(store.read_with(cx, |s, _| {
            s.plugin_blocks.iter().any(|b| b.id == "blk-right-1")
        }));

        // Reconciliação após reconexão mantém sid-term-1 vivo no daemon e poda entrada adulterada de outro workspace.
        store.update(cx, |s, _| {
            s.sidebar_terminals
                .insert("ws2".into(), "sid-term-1".into());
            s.pane_slots.push("main-term-1".into());
            s.sidebar_terminals
                .insert("ws1_hijack".into(), "main-term-1".into());
            s.terminals = vec![
                TerminalInfo {
                    id: "sid-term-1".into(),
                    workspace_id: Some("ws1".into()),
                    title: "zsh".into(),
                    cwd: "/tmp/p1".into(),
                    state: flux_protocol::AgentState::Idle,
                    message: None,
                    exit_code: None,
                },
                TerminalInfo {
                    id: "main-term-1".into(),
                    workspace_id: Some("ws1_hijack".into()),
                    title: "main".into(),
                    cwd: "/tmp/p1".into(),
                    state: flux_protocol::AgentState::Idle,
                    message: None,
                    exit_code: None,
                },
            ];
            s.reconcile_sidebar_terminals(1);
            assert_eq!(s.sidebar_terminal_id("ws1"), Some("sid-term-1"));
            assert_eq!(s.sidebar_terminal_id("ws2"), None);
            assert_eq!(s.sidebar_terminal_id("ws1_hijack"), None);

            // Se o daemon reiniciar e terminal.list vier vazio, poda sid-term-1.
            s.terminals.clear();
            s.reconcile_sidebar_terminals(2);
            assert_eq!(s.sidebar_terminal_id("ws1"), None);
        });
    }

    #[gpui::test]
    fn neon_review_regressions_resize_attach_backoff_create_race_browser_dismiss_and_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        use flux_protocol::{PluginBlockInstance, Project, TerminalInfo, Workspace};

        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, _| shell.store.clone());
        let win = cx.windows()[0];

        // (5) focused_project não usa ws_id como project_id enquanto workspaces não carregou.
        store.update(cx, |s, _| {
            s.workspace = Some("ws-loading".into());
            assert_eq!(s.focused_project(), None);
        });

        // (1) resize não grava sizes nem envia RPC desconectado ou sem screen; reemite após reconexão.
        store.update(cx, |s, _| {
            s.connected = false;
            let _ = s.take_sent_messages();
            s.resize("term-r", 80, 24);
            assert!(s.take_sent_messages().is_empty());

            s.connected = true;
            s.resize("term-r", 80, 24); // sem screen anexado
            assert!(s.take_sent_messages().is_empty());

            s.screens
                .insert("term-r".into(), crate::state::Screen::default());
            s.resize("term-r", 80, 24);
            let sent = s.take_sent_messages();
            assert!(
                sent.iter()
                    .any(|m| m["method"] == "terminal.resize" && m["params"]["cols"] == 80)
            );
            // Mesmo tamanho depois não reenvia.
            s.resize("term-r", 80, 24);
            assert!(s.take_sent_messages().is_empty());
        });

        // Prepara projetos/workspaces/plugin Chrome ativo.
        store.update(cx, |s, cx| {
            s.connected = true;
            s.terminals_loaded = false;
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
            s.official = vec![OfficialPlugin {
                id: "browser".into(),
                name: "Navegador".into(),
                installed: true,
                enabled: true,
                engine: "chrome".into(),
                engines: vec!["chrome".into()],
                enabled_engines: vec!["chrome".into()],
                ..OfficialPlugin::default()
            }];
            assert_eq!(s.focused_project().as_deref(), Some("p1"));
            s.sidebar_terminals.insert("ws1".into(), "stale-1".into());
            let _ = s.take_sent_messages();

            // (2) sync_sidebar_terminal NÃO anexa nem cria antes de terminals_loaded.
            s.sync_sidebar_terminal(true);
            assert!(s.take_sent_messages().is_empty());

            // Após terminals_loaded, anexa; erro transitório aplica backoff sem loop quente.
            s.terminals_loaded = true;
            s.terminals.push(TerminalInfo {
                id: "stale-1".into(),
                workspace_id: Some("ws1".into()),
                title: "zsh".into(),
                cwd: "/tmp/p1".into(),
                state: flux_protocol::AgentState::Idle,
                message: None,
                exit_code: None,
            });
            s.sync_sidebar_terminal(true);
            let attach_id = s.last_sent_id();
            let sent = s.take_sent_messages();
            assert!(
                sent.iter()
                    .any(|m| m["method"] == "terminal.attach" && m["params"]["id"] == "stale-1")
            );

            s.on_message(serde_json::json!({
                "id": attach_id,
                "error": {"code": -32000, "message": "erro temporário"}
            }));
            s.sync_sidebar_terminal(true);
            assert!(
                s.take_sent_messages().is_empty(),
                "backoff deve impedir loop quente de attach"
            );

            // Erro 'não encontrado' poda o ID e dispara terminal.list para reconciliar.
            s.retry_sidebar_terminal("ws1");
            let attach_id2 = s.last_sent_id();
            let _ = s.take_sent_messages();
            s.on_message(serde_json::json!({
                "id": attach_id2,
                "error": {"code": -32000, "message": "terminal não encontrado: stale-1"}
            }));
            assert_eq!(s.sidebar_terminal_id("ws1"), None);
            let after_missing = s.take_sent_messages();
            assert!(after_missing.iter().any(|m| m["method"] == "terminal.list"));

            // (6) terminal.create concorrente invalidado por restart mata o PTY órfão.
            s.sync_sidebar_terminal(true);
            let old_create_id = s.last_sent_id();
            let _ = s.take_sent_messages();
            s.restart_sidebar_terminal("ws1");
            let new_create_id = s.last_sent_id();
            let _ = s.take_sent_messages();

            // Resposta do create antigo chega depois: deve matar orphan-1 imediatamente e não registrar.
            s.on_message(serde_json::json!({
                "id": old_create_id,
                "result": {
                    "id": "orphan-1",
                    "workspace_id": "ws1",
                    "title": "zsh",
                    "cwd": "/tmp/p1",
                    "state": "idle",
                    "message": null,
                    "exit_code": null
                }
            }));
            let killed = s.take_sent_messages();
            assert!(
                killed
                    .iter()
                    .any(|m| m["method"] == "terminal.kill" && m["params"]["id"] == "orphan-1")
            );
            assert_eq!(s.sidebar_terminal_id("ws1"), None);

            // Resposta do create novo é aceita.
            s.on_message(serde_json::json!({
                "id": new_create_id,
                "result": {
                    "id": "fresh-2",
                    "workspace_id": "ws1",
                    "title": "zsh",
                    "cwd": "/tmp/p1",
                    "state": "idle",
                    "message": null,
                    "exit_code": null
                }
            }));
            assert_eq!(s.sidebar_terminal_id("ws1"), Some("fresh-2"));
            cx.notify();
        });

        // (4) Ação do agente em background não sobrescreve preferência nem abre painel após dismiss;
        // `@flux-browser` usa modo temporário sem sobrescrever `right_panel_modes`.
        shell.update(cx, |shell, cx| {
            shell.right_panel_modes.insert("p1".into(), "files".into());
            shell.open_review(cx);
            shell.review_animate = false;
        });
        store.update(cx, |s, cx| {
            s.on_message(serde_json::json!({
                "method": "plugin.event",
                "params": {"kind": "browser", "data": {"action": "click"}}
            }));
            assert!(!s.browser.panel_requested);
            assert!(s.browser.agent_activity);
            cx.notify();
        });
        assert_eq!(
            shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
            super::RightPanelMode::Files
        );

        // `@flux-browser` abre temporariamente sem sobrescrever `p1 -> files`.
        store.update(cx, |s, cx| {
            s.prompt("t1", "@flux-browser chromium", &[]);
            cx.notify();
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert_eq!(
            shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
            super::RightPanelMode::Browser
        );
        assert_eq!(
            shell.read_with(cx, |s, _| s.right_panel_modes.get("p1").cloned()),
            Some("files".into())
        );

        // Fechar no modo Navegador ativa dismissed e pausa watch; ação de agente não reabre.
        shell.update(cx, |shell, cx| shell.close_review(cx));
        assert!(store.read_with(cx, |s, _| s.browser.dismissed && !s.is_browser_watching()));
        store.update(cx, |s, cx| {
            s.on_message(serde_json::json!({
                "method": "plugin.event",
                "params": {"kind": "browser", "data": {"action": "open"}}
            }));
            assert!(!s.browser.panel_requested);
            assert!(!s.browser.agent_activity);
            cx.notify();
        });

        // (9) Reabrir após fechar restaura a última opção salva (mesmo se picker override estava ativo).
        shell.update(cx, |shell, cx| {
            shell.review_open = true;
            shell.review_closing = false;
            shell.review_animate = false;
            shell.right_panel_picker_for = Some("p1".into());
            shell.close_review(cx);
            assert!(shell.right_panel_picker_for.is_none());
            shell.review_open = true;
            shell.review_closing = false;
            shell.review_animate = false;
            assert_eq!(
                shell.current_right_panel_mode(cx),
                super::RightPanelMode::Files
            );
        });

        // (7) editor_input_focused e Esc de save_as não interferem quando fora do modo Arquivos;
        // Esc no terminal lateral continua indo para o PTY (`\x1b`).
        store.update(cx, |s, _| {
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(std::sync::Arc::new(flux_protocol::FileContent {
                path: "src/main.rs".into(),
                content: "base\n".into(),
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some("v1".into()),
                readonly_reason: None,
            }));
            s.update_draft("ws1", "src/main.rs", "rascunho\n".into());
            s.set_save_as_open("ws1", "src/main.rs", true);
        });
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.save_as_target = Some(("ws1".into(), "src/main.rs".into()));
                shell
                    .right_panel_modes
                    .insert("p1".into(), "terminal".into());
                window.focus(&shell.sidebar_terminal_focus, cx);
                assert!(!shell.editor_input_focused(window, cx));
                cx.notify();
            });
        });
        for _ in 0..2 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let _ = store.read_with(cx, |s, _| s.take_sent_messages());
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
        assert!(
            shell.read_with(cx, |s, _| s.save_as_target.is_some()),
            "Esc no terminal não deve fechar save_as oculto"
        );
        let esc_sent = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(
            esc_sent.iter().any(|m| {
                m["method"] == "terminal.input"
                    && m["params"]["id"] == "fresh-2"
                    && m["params"]["data"] == "Gw==" // base64("\x1b")
            }),
            "Esc no terminal lateral deveria ir para o PTY: {esc_sent:?}"
        );

        // (8) Recuperação de rascunho órfão limpa plugin ativo em Place::Right.
        store.update(cx, |s, cx| {
            s.plugin_blocks.push(PluginBlockInstance {
                id: "blk-cover-1".into(),
                plugin_id: "uso".into(),
                block_id: "painel".into(),
                title: "Uso".into(),
                workspace_id: Some("ws1".into()),
                kind: "ui".into(),
                terminal_id: None,
                root: None,
            });
            s.dock_active
                .insert(crate::state::dock::Place::Right, "blk-cover-1".into());
            s.open_orphan_recovery = true;
            cx.notify();
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(store.read_with(cx, |s, _| {
            !s.dock_active
                .contains_key(&crate::state::dock::Place::Right)
        }));
        assert_eq!(
            shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
            super::RightPanelMode::Files
        );
    }

    #[gpui::test]
    fn neon_recheck_browser_reopen_palette_focus_readonly_and_errors(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::shell::PaletteAction;
        use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
        use flux_protocol::{FileContent, Project, TerminalInfo, Workspace};
        use gpui_kit::Focusable;

        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, _| shell.store.clone());
        let win = cx.windows()[0];

        store.update(cx, |s, cx| {
            s.connected = true;
            s.terminals_loaded = true;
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
            s.official = vec![OfficialPlugin {
                id: "browser".into(),
                name: "Navegador".into(),
                installed: true,
                enabled: true,
                engine: "chrome".into(),
                engines: vec!["chrome".into()],
                enabled_engines: vec!["chrome".into()],
                ..OfficialPlugin::default()
            }];
            s.terminals.push(TerminalInfo {
                id: "main-t".into(),
                workspace_id: Some("ws1".into()),
                title: "main".into(),
                cwd: "/tmp/p1".into(),
                state: flux_protocol::AgentState::Idle,
                message: None,
                exit_code: None,
            });
            s.focused = Some("main-t".into());
            s.screens
                .insert("main-t".into(), crate::state::Screen::default());
            s.pending_questions.insert(
                "main-t".into(),
                flux_protocol::QuestionRequest {
                    request_id: "q-rp".into(),
                    thread_id: "main-t".into(),
                    questions: vec![flux_protocol::QuestionSpec {
                        question: "Prosseguir?".into(),
                        options: vec!["Sim".into(), "Não".into()],
                        multi_select: false,
                    }],
                },
            );
            cx.notify();
        });

        // 1) Restauração de modo browser salvo (open=false, watching=false) liga watch, seta open=true
        //    e aceita browser.url e browser.frame efetivamente.
        let _ = store.read_with(cx, |s, _| s.take_sent_messages());
        shell.update(cx, |shell, cx| {
            shell
                .right_panel_modes
                .insert("p1".into(), "browser".into());
            shell.review_open = true;
            shell.review_closing = false;
            shell.review_animate = false;
            cx.notify();
        });
        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let sent_restore = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(sent_restore.iter().any(|m| m["method"] == "browser.watch"));
        assert!(store.read_with(cx, |s, _| s.browser.open && s.is_browser_watching()));

        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(&[10, 20, 30], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        let frame_json = serde_json::json!({
            "data": BASE64.encode(jpeg),
            "width": 640,
            "height": 480
        });
        store.update(cx, |s, _| {
            assert!(s.on_message(serde_json::json!({
                "method": "browser.url",
                "params": {"url": "http://localhost:3000/ok"}
            })));
            assert_eq!(s.browser.url, "http://localhost:3000/ok");
            let shot = crate::state::browser::Shot::decode(&frame_json).unwrap();
            assert!(s.on_browser_frame(shot));
            assert!(s.browser.shot.is_some());
        });

        // Fechar (Ctrl+B) e reabrir (Ctrl+B) no modo Navegador limpa dismissed e religa watch.
        shell.update(cx, |shell, cx| shell.close_review(cx));
        assert!(store.read_with(cx, |s, _| s.browser.dismissed && !s.is_browser_watching()));
        let _ = store.read_with(cx, |s, _| s.take_sent_messages());
        shell.update(cx, |shell, cx| {
            shell.open_review(cx);
            shell.review_animate = false;
        });
        let sent_reopen = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(sent_reopen.iter().any(|m| m["method"] == "browser.watch"));
        assert!(store.read_with(cx, |s, _| !s.browser.dismissed
            && s.browser.open
            && s.is_browser_watching()));

        // 2) PaletteAction::OpenFile limpa browser_temp_for após @flux-browser.
        shell.update(cx, |shell, cx| {
            shell
                .right_panel_modes
                .insert("p1".into(), "terminal".into());
            shell.browser_temp_for = Some("p1".into());
            assert_eq!(
                shell.current_right_panel_mode(cx),
                super::RightPanelMode::Browser
            );
        });
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.run_palette_action(PaletteAction::OpenFile("src/a.rs".into()), window, cx);
                assert!(shell.browser_temp_for.is_none());
                assert_eq!(
                    shell.current_right_panel_mode(cx),
                    super::RightPanelMode::Files
                );
            });
        });

        // 4a) Arquivo readonly/binário em Files foca file_search (nunca file_editor desmontado).
        store.update(cx, |s, _| {
            s.selected_files.insert("ws1".into(), "bin.dat".into());
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(std::sync::Arc::new(FileContent {
                path: "bin.dat".into(),
                content: String::new(),
                truncated: false,
                binary: true,
                utf8_valid: true,
                version: None,
                readonly_reason: None,
            }));
            assert!(!s.has_editable_file());
        });
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.set_right_panel_mode(super::RightPanelMode::Files, window, cx);
                assert!(
                    shell
                        .file_search
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                );
                assert!(
                    !shell
                        .file_editor
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                );
            });
        });

        // 3a) Picker navega por Tab/Shift+Tab/setas e não vaza teclas para pending_questions/PTY.
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.set_right_panel_mode(super::RightPanelMode::Picker, window, cx);
                assert!(shell.right_panel_focus.pick_files.is_focused(window));
            });
        });
        for _ in 0..2 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
        assert!(cx.update(|window, app| {
            shell
                .read(app)
                .right_panel_focus
                .pick_browser
                .is_focused(window)
        }));
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("down").unwrap());
        assert!(cx.update(|window, app| {
            shell
                .read(app)
                .right_panel_focus
                .pick_terminal
                .is_focused(window)
        }));
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("shift-tab").unwrap());
        assert!(cx.update(|window, app| {
            shell
                .read(app)
                .right_panel_focus
                .pick_browser
                .is_focused(window)
        }));
        let _ = store.read_with(cx, |s, _| s.take_sent_messages());
        for k in ["1", "a"] {
            cx.dispatch_keystroke(win, gpui::Keystroke::parse(k).unwrap());
        }
        assert!(store.read_with(cx, |s, _| s.pending_questions.contains_key("main-t")));
        assert!(store.read_with(cx, |s, _| {
            !s.take_sent_messages()
                .iter()
                .any(|m| m["method"] == "terminal.input")
        }));

        // 4b + 3b) Ativar/desativar Chrome move foco fora de handles desmontados; botões indisponíveis
        //          navegam por Tab/setas e isolam teclas de pending_questions/PTY.
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.set_right_panel_mode(super::RightPanelMode::Browser, window, cx);
                assert!(shell.browser_focus.is_focused(window));
            });
        });
        store.update(cx, |s, cx| {
            s.official[0].enabled = false;
            cx.notify();
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.update(|window, app| {
            shell
                .read(app)
                .right_panel_focus
                .br_settings
                .is_focused(window)
        }));
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
        assert!(cx.update(|window, app| {
            shell
                .read(app)
                .right_panel_focus
                .br_retry
                .is_focused(window)
        }));
        let _ = store.read_with(cx, |s, _| s.take_sent_messages());
        for k in ["1", "a"] {
            cx.dispatch_keystroke(win, gpui::Keystroke::parse(k).unwrap());
        }
        assert!(store.read_with(cx, |s, _| s.pending_questions.contains_key("main-t")));
        assert!(store.read_with(cx, |s, _| {
            !s.take_sent_messages()
                .iter()
                .any(|m| m["method"] == "terminal.input")
        }));

        // Reativar Chrome move foco para fora dos botões desmontados.
        store.update(cx, |s, cx| {
            s.official[0].enabled = true;
            cx.notify();
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.update(|window, app| {
            let sh = shell.read(app);
            !sh.right_panel_focus.is_browser_unavail_focused(window)
                && (sh.browser_focus.is_focused(window)
                    || sh
                        .browser_url
                        .read(app)
                        .focus_handle(app)
                        .is_focused(window))
        }));

        // 5) Recuperar terminal inexistente não polui erro global; desconexão limpa sidebar_terminal_errors.
        store.update(cx, |s, cx| {
            s.error = None;
            s.sidebar_terminals.insert("ws1".into(), "gone-1".into());
            s.terminals.push(TerminalInfo {
                id: "gone-1".into(),
                workspace_id: Some("ws1".into()),
                title: "zsh".into(),
                cwd: "/tmp/p1".into(),
                state: flux_protocol::AgentState::Idle,
                message: None,
                exit_code: None,
            });
            s.sync_sidebar_terminal(true);
            let attach_id = s.last_sent_id();
            s.on_message(serde_json::json!({
                "id": attach_id,
                "error": {"code": -32000, "message": "terminal não encontrado: gone-1"}
            }));
            assert_eq!(s.error, None);
            assert_eq!(s.sidebar_terminal_id("ws1"), None);

            s.sidebar_terminal_errors
                .insert("ws1".into(), "erro antigo".into());
            s.disconnect_for_test(cx);
            assert!(s.sidebar_terminal_errors.is_empty());
        });
    }

    #[gpui::test]
    fn neon_project_switch_browser_watch_settings_and_mounted_focus_recovery(
        cx: &mut gpui::TestAppContext,
    ) {
        use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
        use flux_protocol::{Project, Workspace};
        use gpui_kit::Focusable;

        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, _| shell.store.clone());
        let win = cx.windows()[0];

        store.update(cx, |s, cx| {
            s.connected = true;
            s.terminals_loaded = true;
            s.projects = vec![
                Project {
                    id: "p1".into(),
                    name: "p1".into(),
                    root_path: "/tmp/p1".into(),
                },
                Project {
                    id: "p2".into(),
                    name: "p2".into(),
                    root_path: "/tmp/p2".into(),
                },
            ];
            s.workspaces = vec![
                Workspace {
                    id: "ws1".into(),
                    project_id: "p1".into(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    path: "/tmp/p1".into(),
                    is_worktree: false,
                },
                Workspace {
                    id: "ws2".into(),
                    project_id: "p2".into(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    path: "/tmp/p2".into(),
                    is_worktree: false,
                },
            ];
            s.workspace = Some("ws1".into());
            s.official = vec![OfficialPlugin {
                id: "browser".into(),
                name: "Navegador".into(),
                installed: true,
                enabled: true,
                engine: "chrome".into(),
                engines: vec!["chrome".into()],
                enabled_engines: vec!["chrome".into()],
                ..OfficialPlugin::default()
            }];
            cx.notify();
        });
        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(820.)));

        // (1) Fechar browser em p1 -> abrir p2 em Files -> voltar p1 (Browser) limpa dismissed e religa watch + frames.
        shell.update(cx, |shell, cx| {
            shell
                .right_panel_modes
                .insert("p1".into(), "browser".into());
            shell.right_panel_modes.insert("p2".into(), "files".into());
            shell.open_review(cx);
            shell.review_animate = false;
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(store.read_with(cx, |s, _| s.is_browser_watching()));

        shell.update(cx, |shell, cx| shell.close_review(cx));
        assert!(store.read_with(cx, |s, _| s.browser.dismissed && !s.is_browser_watching()));

        store.update(cx, |s, cx| s.select_workspace(Some("ws2".into()), cx));
        shell.update(cx, |shell, cx| {
            shell.open_review(cx);
            shell.review_animate = false;
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(store.read_with(cx, |s, _| s.browser.dismissed && !s.is_browser_watching()));

        let _ = store.read_with(cx, |s, _| s.take_sent_messages());
        store.update(cx, |s, cx| s.select_workspace(Some("ws1".into()), cx));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let sent_back = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(
            sent_back.iter().any(|m| m["method"] == "browser.watch"),
            "voltar para p1 com browser visível deve religar watch: {sent_back:?}"
        );
        assert!(store.read_with(cx, |s, _| !s.browser.dismissed
            && s.browser.open
            && s.is_browser_watching()));

        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(&[1, 2, 3], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        let frame_json =
            serde_json::json!({"data": BASE64.encode(jpeg), "width": 320, "height": 240});
        store.update(cx, |s, _| {
            assert!(s.on_browser_frame(crate::state::browser::Shot::decode(&frame_json).unwrap()));
        });

        // Enquanto Settings está aberto, browser.unwatch é enviado e open_review não religa watch.
        let _ = store.read_with(cx, |s, _| s.take_sent_messages());
        shell.update(cx, |shell, cx| shell.open_settings(cx));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(store.read_with(cx, |s, _| !s.is_browser_watching()));
        let _ = store.read_with(cx, |s, _| s.take_sent_messages());
        shell.update(cx, |shell, cx| shell.open_review(cx));
        let sent_settings = store.read_with(cx, |s, _| s.take_sent_messages());
        assert!(!sent_settings.iter().any(|m| m["method"] == "browser.watch"));
        shell.update(cx, |shell, cx| shell.close_settings(cx));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(store.read_with(cx, |s, _| s.is_browser_watching()));

        // (2a) sidebar_terminal_focus montado em loading/error/empty preserva atalho Ctrl+B.
        store.update(cx, |s, _| {
            s.sidebar_terminal_errors
                .insert("ws1".into(), "falha ao criar".into());
        });
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.review_animate = false;
                shell.set_right_panel_mode(super::RightPanelMode::Terminal, window, cx);
                assert!(shell.sidebar_terminal_focus.is_focused(window));
            });
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("rp-terminal-error").is_some());
        assert!(cx.update(|window, app| shell.read(app).sidebar_terminal_focus.is_focused(window)));
        // Ctrl+B fecha o painel normalmente com o foco no estado de erro do terminal.
        cx.dispatch_keystroke(win, gpui::Keystroke::parse("ctrl-b").unwrap());
        assert!(shell.read_with(cx, |s, _| s.review_closing || !s.review_open));

        // (2b) save_as_input desmontado com Files ativo recupera foco para file_search/file_editor,
        //      inclusive ao trocar de arquivo ou workspace com salvar-como aberto no anterior.
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.review_open = true;
                shell.review_closing = false;
                shell.review_animate = false;
                shell.save_as_target = None;
                shell.right_panel_modes.insert("p1".into(), "files".into());
                let fh = shell.save_as_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
                cx.notify();
            });
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.update(|window, app| {
            let sh = shell.read(app);
            !sh.save_as_input
                .read(app)
                .focus_handle(app)
                .is_focused(window)
                && sh
                    .file_search
                    .read(app)
                    .focus_handle(app)
                    .is_focused(window)
        }));

        // Troca de arquivo com save_as_open=true em ws1/a.rs para arquivo editável ws1/b.rs -> foca file_editor.
        store.update(cx, |s, cx| {
            s.selected_files.insert("ws1".into(), "a.rs".into());
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(std::sync::Arc::new(flux_protocol::FileContent {
                path: "a.rs".into(),
                content: "fn a() {}\n".into(),
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some("v1".into()),
                readonly_reason: None,
            }));
            s.update_draft("ws1", "a.rs", "fn a() { /* edit */ }\n".into());
            s.set_save_as_open("ws1", "a.rs", true);
            cx.notify();
        });
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.save_as_target = Some(("ws1".into(), "a.rs".into()));
                let fh = shell.save_as_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
                cx.notify();
            });
        });
        // Troca para arquivo editável ws1/b.rs (save_as_target continua Some(("ws1","a.rs"))!).
        store.update(cx, |s, cx| {
            s.selected_files.insert("ws1".into(), "b.rs".into());
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(std::sync::Arc::new(flux_protocol::FileContent {
                path: "b.rs".into(),
                content: "fn b() {}\n".into(),
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some("v1".into()),
                readonly_reason: None,
            }));
            cx.notify();
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.update(|window, app| {
            let sh = shell.read(app);
            !sh.save_as_input
                .read(app)
                .focus_handle(app)
                .is_focused(window)
                && sh
                    .file_editor
                    .read(app)
                    .focus_handle(app)
                    .is_focused(window)
        }));

        // Troca para arquivo não editável ws1/bin.dat -> foca file_search.
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                let fh = shell.save_as_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
                cx.notify();
            });
        });
        store.update(cx, |s, cx| {
            s.selected_files.insert("ws1".into(), "bin.dat".into());
            s.ws_file_ws = Some("ws1".into());
            s.ws_file = Some(std::sync::Arc::new(flux_protocol::FileContent {
                path: "bin.dat".into(),
                content: String::new(),
                truncated: false,
                binary: true,
                utf8_valid: true,
                version: None,
                readonly_reason: None,
            }));
            cx.notify();
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.update(|window, app| {
            let sh = shell.read(app);
            !sh.save_as_input
                .read(app)
                .focus_handle(app)
                .is_focused(window)
                && sh
                    .file_search
                    .read(app)
                    .focus_handle(app)
                    .is_focused(window)
        }));

        // Volta para ws1/a.rs (com save_as_open=true), foca save_as_input e troca de workspace para ws2 (Files, sem arquivo).
        store.update(cx, |s, cx| {
            s.selected_files.insert("ws1".into(), "a.rs".into());
            cx.notify();
        });
        cx.update(|window, app| {
            shell.update(app, |shell, cx| {
                let fh = shell.save_as_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
                cx.notify();
            });
        });
        store.update(cx, |s, cx| {
            s.select_workspace(Some("ws2".into()), cx);
        });
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(cx.update(|window, app| {
            let sh = shell.read(app);
            !sh.save_as_input
                .read(app)
                .focus_handle(app)
                .is_focused(window)
                && sh
                    .file_search
                    .read(app)
                    .focus_handle(app)
                    .is_focused(window)
        }));
    }

    #[gpui::test]
    fn flux_visual_assistant_orchestration_panel_and_prefs(cx: &mut gpui::TestAppContext) {
        use crate::prefs::UiPrefs;
        use crate::shell::right_panel::RightPanelMode;

        cx.update(gpui_kit::init);
        let prefs_path = std::env::temp_dir().join(format!(
            "flux-visual-orch-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        crate::prefs::with_test_path(prefs_path.clone(), || {
            let (shell, cx) = cx.add_window_view(Shell::new);
            shell.update(cx, |shell, cx| {
                // Evita loop contínuo de request_animation_frame em teste headless.
                shell.reduced_motion = true;
                shell.right_panel_modes.insert("p1".into(), "files".into());
                shell.store.update(cx, |s, cx| {
                    s.projects.push(flux_protocol::Project {
                        id: "p1".into(),
                        name: "Luna".into(),
                        root_path: "/tmp/luna".into(),
                    });
                    s.workspaces.push(flux_protocol::Workspace {
                        id: "ws1".into(),
                        project_id: "p1".into(),
                        name: "main".into(),
                        path: "/tmp/luna".into(),
                        branch: Some("main".into()),
                        is_worktree: false,
                    });
                    s.threads.push(flux_protocol::Thread {
                        id: "thr_parent".into(),
                        workspace_id: "ws1".into(),
                        provider_id: "antigravity".into(),
                        title: "Revisão".into(),
                        state: flux_protocol::AgentState::Working,
                        mode: "ask".into(),
                    });
                    s.workspace = Some("ws1".into());
                    s.active = Some("thr_parent".into());
                    s.focused = Some("thr_parent".into());
                    s.assistant_thread_id = Some("thr_parent".into());
                    s.assistant_open = true;
                    s.chats
                        .insert("thr_parent".into(), crate::state::Chat::default());
                    cx.notify();
                });
                shell.assistant_open = true;
                shell.review_open = false;
                cx.notify();
            });
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }

            // 1. Assistente global limpo: mascote presente e sem caixa de atenção vazia.
            assert!(cx.debug_bounds("flux-mood-badge").is_some());
            assert!(cx.debug_bounds("flux-tasks-toggle").is_none());

            // 2. Sem subagentes: pílula oculta; abrir via modo Orch mostra só Planejador real.
            assert!(cx.debug_bounds("orch-reopen-pill").is_none());
            assert!(cx.debug_bounds("agent-toggle").is_none());
            shell.update(cx, |shell, cx| {
                shell.orch_panel_for = Some(shell.current_orch_context(cx));
                shell.review_open = true;
                cx.notify();
            });
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            assert!(cx.debug_bounds("rp-orch").is_some());
            assert!(cx.debug_bounds("orch-stage").is_some());
            assert!(cx.debug_bounds("orch-node-planner").is_some());
            assert!(cx.debug_bounds("orch-node-synth").is_none());
            let stage_bounds = cx.debug_bounds("orch-stage").unwrap();
            assert!(f32::from(stage_bounds.size.width) <= 318.0);
            assert_eq!(
                shell.read_with(cx, |s, _| s.right_panel_modes.get("p1").cloned()),
                Some("files".into())
            );

            // Delegação interna do provedor, sem tarefa registrada no daemon.
            shell.update(cx, |shell, cx| {
                shell.store.update(cx, |store, cx| {
                    let chat = store.chats.get_mut("thr_parent").unwrap();
                    chat.apply(
                        "tool_call",
                        1,
                        &serde_json::json!({
                            "toolCallId": "native-1", "title": "spawn_agent",
                            "status": "in_progress", "rawInput": {"model": "modelo-teste"}
                        }),
                    );
                    cx.notify();
                });
            });
            cx.run_until_parked();
            let toggle = cx.debug_bounds("agent-toggle").expect("chamada nativa");
            cx.simulate_click(toggle.center(), gpui::Modifiers::default());
            cx.run_until_parked();
            assert!(cx.debug_bounds("native-agent-entry").is_some());
            cx.simulate_click(toggle.center(), gpui::Modifiers::default());
            cx.run_until_parked();

            // 3. Subagente real em execução aparece no grafo + botão Cancelar no rodapé.
            shell.update(cx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    let sub: flux_protocol::SubagentInfo =
                        serde_json::from_value(serde_json::json!({
                            "task_id": "task_1",
                            "parent_thread_id": "thr_parent",
                            "child_thread_id": "sub_ephemeral",
                            "title": "Conferir layout",
                            "role": "Revisor",
                            "provider": "claude",
                            "isolation": "shared",
                            "status": "working",
                            "started_at": 100,
                            "last_action": "Lendo shell.rs"
                        }))
                        .unwrap();
                    s.subagents.insert("thr_parent".into(), vec![sub]);
                    cx.notify();
                });
            });
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            assert!(cx.debug_bounds("orch-node-task_1").is_some());
            assert!(cx.debug_bounds("orch-node-synth").is_some());
            assert!(cx.debug_bounds("orch-cancel-all").is_some());

            // 4. Fechar painel direito NÃO cancela subagente e exibe pílula de reabertura.
            shell.update(cx, |shell, cx| {
                shell.clear_orch_override(cx);
                shell.review_open = false;
                shell.review_closing = false;
                cx.notify();
            });
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            assert!(cx.debug_bounds("orch-reopen-pill").is_some());
            assert_eq!(
                shell.read_with(cx, |s, cx| {
                    s.store.read(cx).visible_subagents("thr_parent").len()
                }),
                1
            );

            // O indicador do chat continua interativo com o painel fechado.
            for expanded in [true, false] {
                let toggle = cx
                    .debug_bounds("agent-toggle")
                    .expect("indicador de subagentes");
                cx.simulate_click(toggle.center(), gpui::Modifiers::default());
                cx.run_until_parked();
                assert_eq!(cx.debug_bounds("agent-entry-task_1").is_some(), expanded);
            }

            // 5. Clicar na pílula reabre `RightPanelMode::Orch`.
            let reopen = cx.debug_bounds("orch-reopen-pill").unwrap();
            cx.simulate_click(reopen.center(), gpui::Modifiers::default());
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            assert_eq!(
                shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
                RightPanelMode::Orch
            );

            // 6. Toggle `reduced_motion` integra `cx.set_reduce_motion` e persiste sem apagar `right_panel_modes`.
            shell.update(cx, |shell, cx| {
                shell.set_reduced_motion(true, cx);
                assert!(cx.reduce_motion());
                shell.persist_prefs(cx);
            });
            let loaded = UiPrefs::load();
            assert_eq!(loaded.reduced_motion, Some(true));
            assert_eq!(
                loaded.right_panel_modes.get("p1").map(String::as_str),
                Some("files")
            );

            // O histórico continua navegável após a dispensa no painel lateral.
            shell.update(cx, |shell, cx| {
                shell.store.update(cx, |store, cx| {
                    store.subagents.get_mut("thr_parent").unwrap()[0].status =
                        flux_protocol::SubagentStatus::Completed;
                    store.dismissed_subagents.insert("task_1".into());
                    store
                        .chats
                        .get_mut("thr_parent")
                        .unwrap()
                        .native_agents
                        .clear();
                    let _ = store.take_sent_messages();
                    cx.notify();
                });
            });
            cx.run_until_parked();
            for selector in ["agent-toggle", "agent-entry-task_1"] {
                let target = cx.debug_bounds(selector).expect(selector);
                cx.simulate_click(target.center(), gpui::Modifiers::default());
                cx.run_until_parked();
            }
            let sent = shell.read_with(cx, |s, cx| s.store.read(cx).take_sent_messages());
            assert!(
                sent.iter()
                    .any(|m| m["method"] == "acp.subagent_open"
                        && m["params"]["task_id"] == "task_1")
            );
        });
        let _ = std::fs::remove_file(&prefs_path);
    }

    #[gpui::test]
    fn neon_review_38dc406_context_scope_isolation_autoopen_mood_and_attention(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::blocks::assistant::attention_count;
        use crate::blocks::mascot::MascotMood;
        use crate::prefs::UiPrefs;
        use crate::shell::right_panel::RightPanelMode;
        use crate::shell::{OrchContext, PaletteAction};

        cx.update(gpui_kit::init);
        let prefs_path = std::env::temp_dir().join(format!(
            "flux-neon-38dc406-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        crate::prefs::with_test_path(prefs_path.clone(), || {
            let (shell, cx) = cx.add_window_view(Shell::new);
            let win = cx.windows()[0];
            shell.update(cx, |shell, cx| {
                shell.set_reduced_motion(true, cx);
                shell.right_panel_modes.insert("p1".into(), "files".into());
                shell
                    .right_panel_modes
                    .insert("p2".into(), "terminal".into());
                shell.review_open = false;
                shell.prefs.review_open = false;
                shell.store.update(cx, |s, cx| {
                    s.projects = vec![
                        flux_protocol::Project {
                            id: "p1".into(),
                            name: "Um".into(),
                            root_path: "/tmp/p1".into(),
                        },
                        flux_protocol::Project {
                            id: "p2".into(),
                            name: "Dois".into(),
                            root_path: "/tmp/p2".into(),
                        },
                    ];
                    s.workspaces = vec![
                        flux_protocol::Workspace {
                            id: "ws1".into(),
                            project_id: "p1".into(),
                            name: "main".into(),
                            path: "/tmp/p1".into(),
                            branch: Some("main".into()),
                            is_worktree: false,
                        },
                        flux_protocol::Workspace {
                            id: "ws2".into(),
                            project_id: "p2".into(),
                            name: "main".into(),
                            path: "/tmp/p2".into(),
                            branch: Some("main".into()),
                            is_worktree: false,
                        },
                    ];
                    s.threads = vec![
                        flux_protocol::Thread {
                            id: "t1".into(),
                            workspace_id: "ws1".into(),
                            provider_id: "antigravity".into(),
                            title: "Thread 1".into(),
                            state: flux_protocol::AgentState::Working,
                            mode: "ask".into(),
                        },
                        flux_protocol::Thread {
                            id: "t2".into(),
                            workspace_id: "ws2".into(),
                            provider_id: "claude".into(),
                            title: "Thread 2".into(),
                            state: flux_protocol::AgentState::Idle,
                            mode: "ask".into(),
                        },
                    ];
                    s.workspace = Some("ws1".into());
                    s.active = Some("t1".into());
                    s.focused = Some("t1".into());
                    s.pane_count = 2;
                    s.pane_slots = vec!["t1".into(), "t2".into()];
                    s.chats.insert("t1".into(), crate::state::Chat::default());
                    s.chats.insert("t2".into(), crate::state::Chat::default());
                    cx.notify();
                });
                cx.notify();
            });
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }

            // 1) Auto-open por Working subagent não persiste `review_open = true` em `ui.json`.
            shell.update(cx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    let sub: flux_protocol::SubagentInfo =
                        serde_json::from_value(serde_json::json!({
                            "task_id": "run_a_1",
                            "parent_thread_id": "t1",
                            "child_thread_id": "sub_a_1",
                            "title": "Exec",
                            "role": "Executor",
                            "provider": "claude",
                            "isolation": "shared",
                            "status": "working",
                            "started_at": 1000
                        }))
                        .unwrap();
                    s.subagents.insert("t1".into(), vec![sub]);
                    cx.notify();
                });
            });
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            assert!(shell.read_with(cx, |s, _| s.review_open && s.review_auto_opened));
            shell.update(cx, |shell, cx| shell.persist_prefs(cx));
            assert!(
                !UiPrefs::load().review_open,
                "auto-open não deve persistir review_open"
            );

            // 2) Escopo por contexto: trocar para `p2` não vaza `Orch` de `p1`.
            shell.update(cx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    s.select_tab("t2", cx);
                });
            });
            assert_eq!(
                shell.read_with(cx, |s, cx| s.current_right_panel_mode(cx)),
                RightPanelMode::Terminal
            );
            // Em multipane, `t2` enxerga `t1` ativo em `others`.
            assert_eq!(
                shell.read_with(cx, |s, cx| s.orch_snapshot(cx).others.len()),
                1
            );

            // 3) `PaletteAction::OpenFile` limpa override de `Orch` e abre `Files`.
            shell.update(cx, |shell, cx| {
                shell.store.update(cx, |s, cx| s.select_tab("t1", cx));
                shell.orch_panel_for = Some(shell.current_orch_context(cx));
                assert_eq!(shell.current_right_panel_mode(cx), RightPanelMode::Orch);
            });
            cx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.run_palette_action(
                        PaletteAction::OpenFile("src/main.rs".into()),
                        window,
                        cx,
                    );
                    assert_eq!(shell.current_right_panel_mode(cx), RightPanelMode::Files);
                    assert!(shell.orch_panel_for.is_none());
                });
            });

            // 4) Cancelar no rodapé envia `acp.task_cancel`.
            shell.update(cx, |shell, cx| {
                let _ = shell.store.update(cx, |s, _| s.take_sent_messages());
                shell.orch_panel_for = Some(shell.current_orch_context(cx));
                shell.review_open = true;
                cx.notify();
            });
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            let cancel_btn = cx.debug_bounds("orch-cancel-all").unwrap();
            cx.simulate_click(cancel_btn.center(), gpui::Modifiers::default());
            cx.run_until_parked();
            let sent = shell.update(cx, |s, cx| {
                s.store.update(cx, |st, _| st.take_sent_messages())
            });
            assert!(
                sent.iter().any(
                    |m| m["method"] == "acp.task_cancel" && m["params"]["task_id"] == "run_a_1"
                )
            );

            // 5) Mood: `WaitingInput` / `Attention` prevalece sobre `Working` e streaming exige último item texto.
            shell.update(cx, |shell, cx| {
                shell.store.update(cx, |s, _| {
                    s.assistant_thread_id = Some("t1".into());
                    let chat = s.chats.get_mut("t1").unwrap();
                    chat.turns.push(crate::state::Turn {
                        number: 1,
                        prompt: "oi".into(),
                        running: true,
                        started_at: Some(1),
                        finished_at: None,
                        checkpoint: None,
                        attachments: vec![],
                        diff: None,
                        items: vec![
                            crate::state::Item::Text("antigo".into()),
                            crate::state::Item::Tool {
                                id: "tc1".into(),
                                title: "read".into(),
                                failed: false,
                            },
                        ],
                    });
                });
                // Como o último item é Tool (não Text), não deve mostrar Speaking.
                assert_eq!(shell.current_assistant_mood(cx), MascotMood::Thinking);
                // WaitingInput deve mostrar Attention mesmo com subagente Working.
                shell.store.update(cx, |s, _| {
                    s.threads[0].state = flux_protocol::AgentState::WaitingInput;
                });
                assert_eq!(shell.current_assistant_mood(cx), MascotMood::Attention);
            });

            // 6) `attention_count` exclui `Completed`, `Cancelled` e `dismissed_subagents`.
            shell.update(cx, |shell, cx| {
                shell.store.update(cx, |s, _| {
                    let mk = |id: &str, st: &str| -> flux_protocol::SubagentInfo {
                        serde_json::from_value(serde_json::json!({
                            "task_id": id,
                            "parent_thread_id": "t1",
                            "child_thread_id": format!("sub_{id}"),
                            "title": "X",
                            "role": "R",
                            "provider": "claude",
                            "isolation": "shared",
                            "status": st,
                            "started_at": 1000
                        }))
                        .unwrap()
                    };
                    s.subagents.insert(
                        "t1".into(),
                        vec![
                            mk("done_1", "completed"),
                            mk("canc_1", "cancelled"),
                            mk("dism_1", "working"),
                            mk("fail_1", "failed"),
                        ],
                    );
                    s.dismissed_subagents.insert("dism_1".into());
                    assert_eq!(attention_count(s), 1);
                });
            });

            // 7) Entidades em cache param quando reduced_motion / modal / invisível.
            assert!(!shell.read_with(cx, |s, app| s.assistant_mascot.read(app).is_animating()));
            assert!(!shell.read_with(cx, |s, app| s.orch_mascot.read(app).is_animating()));
            assert!(!shell.read_with(cx, |s, app| s.orch_canvas.read(app).is_animating()));

            // 8) Ordem de foco do picker bate com ordem visual: Files -> Browser -> Terminal -> Orch.
            cx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.set_right_panel_mode(RightPanelMode::Picker, window, cx);
                    assert!(shell.right_panel_focus.pick_files.is_focused(window));
                });
            });
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            cx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            assert!(cx.update(|window, app| {
                shell
                    .read(app)
                    .right_panel_focus
                    .pick_browser
                    .is_focused(window)
            }));
            cx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            assert!(cx.update(|window, app| {
                shell
                    .read(app)
                    .right_panel_focus
                    .pick_terminal
                    .is_focused(window)
            }));
            cx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            assert!(cx.update(|window, app| {
                shell
                    .read(app)
                    .right_panel_focus
                    .pick_orch
                    .is_focused(window)
            }));
            cx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            assert!(cx.update(|window, app| {
                shell
                    .read(app)
                    .right_panel_focus
                    .pick_files
                    .is_focused(window)
            }));

            // 9) Modal pausa e `close_orchestration_ids` dispensa imediatamente sem limpar tarefa mais nova.
            shell.update(cx, |shell, cx| {
                shell.close_orchestration_ids("t1", &["done_1".into()], cx);
                assert!(shell.store.read(cx).dismissed_subagents.contains("done_1"));
                assert!(!shell.store.read(cx).dismissed_subagents.contains("fail_1"));
                shell.palette_open = true;
                assert!(shell.has_modal_overlay());
                cx.notify();
            });
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            assert!(!shell.read_with(cx, |s, app| s.assistant_mascot.read(app).is_animating()));
            assert!(!shell.read_with(cx, |s, app| s.orch_canvas.read(app).is_animating()));

            // 10) `open_conflict_in_editor` limpa `orch_panel_for` e abre `Files`.
            shell.update(cx, |shell, cx| {
                shell.palette_open = false;
                shell.orch_panel_for = Some(shell.current_orch_context(cx));
                assert_eq!(shell.current_right_panel_mode(cx), RightPanelMode::Orch);
            });
            cx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.open_conflict_in_editor("ws1".into(), "src/a.rs".into(), window, cx);
                    assert!(shell.orch_panel_for.is_none());
                    assert_eq!(shell.current_right_panel_mode(cx), RightPanelMode::Files);
                });
            });

            // 11) `orch-other` troca contexto mantendo `Orch` no novo contexto; `review_auto_opened` não vaza.
            shell.update(cx, |shell, cx| {
                shell.review_auto_opened = true;
                shell.review_open = true;
                shell.orch_panel_for = Some(OrchContext::Project("p1".into()));
                shell.store.update(cx, |s, cx| s.select_tab("t2", cx));
                assert!(!shell.review_allowed_for_current(cx));
            });
            cx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.open_linked_thread("t1", true, window, cx);
                    assert_eq!(shell.current_right_panel_mode(cx), RightPanelMode::Orch);
                    // `t1` é a thread do assistente global, então `orch_panel_for` migra para `Assistant`.
                    assert_eq!(shell.orch_panel_for, Some(OrchContext::Assistant));
                });
            });

            // 12) Mood: `Cancelled` não vira `Done`; `turn.running == false` não vira `Speaking`.
            shell.update(cx, |shell, cx| {
                shell.store.update(cx, |s, _| {
                    s.threads[0].state = flux_protocol::AgentState::Done;
                    // `t1` ainda tem `canc_1` (Cancelled) -> não deve ser Done.
                    s.subagents
                        .get_mut("t1")
                        .unwrap()
                        .retain(|sub| sub.status == flux_protocol::SubagentStatus::Cancelled);
                });
                assert_eq!(shell.current_assistant_mood(cx), MascotMood::Idle);
                shell.store.update(cx, |s, _| {
                    s.subagents.clear();
                    s.threads[0].state = flux_protocol::AgentState::Working;
                    let chat = s.chats.get_mut("t1").unwrap();
                    chat.turns.push(crate::state::Turn {
                        number: 2,
                        prompt: "p2".into(),
                        running: false,
                        started_at: Some(2),
                        finished_at: Some(3),
                        checkpoint: None,
                        attachments: vec![],
                        diff: None,
                        items: vec![crate::state::Item::Text("turno encerrado".into())],
                    });
                });
                assert_eq!(shell.current_assistant_mood(cx), MascotMood::Thinking);
            });

            // 13) Foco real + Enter/Space no `settings-reduced-motion-toggle` e `orch-reopen-pill`.
            shell.update(cx, |shell, cx| {
                shell.settings_open = true;
                shell.set_reduced_motion(true, cx);
                cx.notify();
            });
            for _ in 0..2 {
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
            }
            cx.update(|window, app| {
                let fh = shell.read(app).reduced_motion_focus.clone();
                window.focus(&fh, app);
                assert!(fh.is_focused(window));
            });
            cx.dispatch_keystroke(win, gpui::Keystroke::parse("space").unwrap());
            assert!(shell.read_with(cx, |s, app| !s.reduced_motion && !app.reduce_motion()));
            cx.dispatch_keystroke(win, gpui::Keystroke::parse("enter").unwrap());
            assert!(shell.read_with(cx, |s, app| s.reduced_motion && app.reduce_motion()));

            // 14) Timer único coordenado (~20 FPS = 50ms/tick) sem depender de TestWindow::is_active.
            shell.update(cx, |shell, cx| {
                shell.settings_open = false;
                shell.assistant_open = true;
                shell.set_reduced_motion(false, cx);
                shell.palette_open = false;
                shell.window_visible = true;
                shell.force_window_active = Some(true);
                shell.orch_panel_for = Some(shell.current_orch_context(cx));
                shell.review_open = true;
                shell.review_closing = false;
                shell.store.update(cx, |s, _| {
                    let sub: flux_protocol::SubagentInfo =
                        serde_json::from_value(serde_json::json!({
                            "task_id": "live_1",
                            "parent_thread_id": "t1",
                            "child_thread_id": "sub_live_1",
                            "title": "Live",
                            "role": "Executor",
                            "provider": "claude",
                            "isolation": "shared",
                            "status": "working",
                            "started_at": 2000
                        }))
                        .unwrap();
                    s.subagents.insert("t1".into(), vec![sub]);
                });
                cx.notify();
            });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            assert!(shell.read_with(cx, |s, app| s.assistant_mascot.read(app).is_animating()));
            assert!(shell.read_with(cx, |s, app| s.orch_mascot.read(app).is_animating()));
            assert!(shell.read_with(cx, |s, app| s.orch_canvas.read(app).is_animating()));

            let base_ticks = shell.read_with(cx, |s, _| s.continuous_anim_ticks);
            cx.background_executor
                .advance_clock(std::time::Duration::from_millis(60));
            cx.run_until_parked();
            cx.background_executor
                .advance_clock(std::time::Duration::from_millis(60));
            cx.run_until_parked();
            let after_2_ticks = shell.read_with(cx, |s, _| s.continuous_anim_ticks);
            // Mesmo com 3 views ativas, apenas 1 timer coordenado dispara 2 ticks em 2×60ms!
            assert_eq!(after_2_ticks - base_ticks, 2);

            // Perder foco pausa imediatamente (e retomar foco reinicia).
            shell.update(cx, |shell, cx| {
                shell.force_window_active = Some(false);
                cx.notify();
            });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            assert!(!shell.read_with(cx, |s, app| s.assistant_mascot.read(app).is_animating()));
            assert!(!shell.read_with(cx, |s, app| s.orch_canvas.read(app).is_animating()));
            cx.background_executor
                .advance_clock(std::time::Duration::from_millis(200));
            cx.run_until_parked();
            assert_eq!(
                shell.read_with(cx, |s, _| s.continuous_anim_ticks),
                after_2_ticks
            );
            // Retomar foco reinicia automaticamente.
            shell.update(cx, |shell, cx| {
                shell.force_window_active = Some(true);
                cx.notify();
            });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            assert!(shell.read_with(cx, |s, app| s.assistant_mascot.read(app).is_animating()));
            cx.background_executor
                .advance_clock(std::time::Duration::from_millis(60));
            cx.run_until_parked();
            assert_eq!(
                shell.read_with(cx, |s, _| s.continuous_anim_ticks),
                after_2_ticks + 1
            );
            shell.update(cx, |shell, cx| shell.set_reduced_motion(true, cx));
        });
        let _ = std::fs::remove_file(&prefs_path);
    }

    #[gpui::test]
    fn neon_review_08aefcb_root_tab_keybindings_cached_ticks_zombie_timer_and_ctrl_b(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::blocks::mascot::MascotMood;
        use crate::prefs::UiPrefs;
        use crate::shell::{OrchContext, right_panel::RightPanelMode};
        use gpui_kit::{AppContext, Entity, KeyBinding, NoAction, base::Root, px, size};

        cx.update(|cx| {
            gpui_kit::init(cx);
            // Mesmos keybindings reais do `main.rs`.
            cx.bind_keys(
                ["tab", "shift-tab", "escape"]
                    .map(|key| KeyBinding::new(key, NoAction {}, Some(super::TERMINAL_CONTEXT))),
            );
        });

        let prefs_path = std::env::temp_dir().join(format!(
            "flux-neon-08aefcb-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        crate::prefs::with_test_path(prefs_path.clone(), || {
            let shell_slot: std::rc::Rc<std::cell::RefCell<Option<Entity<Shell>>>> =
                std::rc::Rc::new(std::cell::RefCell::new(None));
            let slot_clone = shell_slot.clone();
            let win_handle = cx.open_window(size(px(1280.), px(820.)), move |window, cx| {
                let s = cx.new(|cx| Shell::new(window, cx));
                *slot_clone.borrow_mut() = Some(s.clone());
                Root::new(s, window, cx)
            });
            let shell = shell_slot.borrow().clone().unwrap();
            let mut vcx = gpui::VisualTestContext::from_window(win_handle.into(), cx);
            let win = vcx.windows()[0];

            shell.update(&mut vcx, |shell, cx| {
                shell.set_reduced_motion(false, cx);
                shell.force_window_active = Some(true);
                shell.window_visible = true;
                shell.right_panel_modes.insert("p1".into(), "files".into());
                shell
                    .right_panel_modes
                    .insert("p2".into(), "terminal".into());
                shell.review_open = false;
                shell.prefs.review_open = false;
                shell.store.update(cx, |s, cx| {
                    s.connected = true;
                    s.projects = vec![
                        flux_protocol::Project {
                            id: "p1".into(),
                            name: "Um".into(),
                            root_path: "/tmp/p1".into(),
                        },
                        flux_protocol::Project {
                            id: "p2".into(),
                            name: "Dois".into(),
                            root_path: "/tmp/p2".into(),
                        },
                    ];
                    s.workspaces = vec![
                        flux_protocol::Workspace {
                            id: "ws1".into(),
                            project_id: "p1".into(),
                            name: "main".into(),
                            path: "/tmp/p1".into(),
                            branch: Some("main".into()),
                            is_worktree: false,
                        },
                        flux_protocol::Workspace {
                            id: "ws2".into(),
                            project_id: "p2".into(),
                            name: "main".into(),
                            path: "/tmp/p2".into(),
                            branch: Some("main".into()),
                            is_worktree: false,
                        },
                    ];
                    s.threads = vec![
                        flux_protocol::Thread {
                            id: "t1".into(),
                            workspace_id: "ws1".into(),
                            provider_id: "antigravity".into(),
                            title: "Thread 1".into(),
                            state: flux_protocol::AgentState::Working,
                            mode: "ask".into(),
                        },
                        flux_protocol::Thread {
                            id: "t2".into(),
                            workspace_id: "ws2".into(),
                            provider_id: "claude".into(),
                            title: "Thread 2".into(),
                            state: flux_protocol::AgentState::Idle,
                            mode: "ask".into(),
                        },
                    ];
                    s.workspace = Some("ws1".into());
                    s.active = Some("t1".into());
                    s.focused = Some("t1".into());
                    s.assistant_thread_id = Some("t1".into());
                    s.pane_count = 2;
                    s.pane_slots = vec!["t1".into(), "t2".into()];
                    s.chats.insert("t1".into(), crate::state::Chat::default());
                    s.chats.insert("t2".into(), crate::state::Chat::default());
                    s.pending_questions.insert(
                        "t1".into(),
                        flux_protocol::QuestionRequest {
                            request_id: "q1".into(),
                            thread_id: "t1".into(),
                            questions: vec![flux_protocol::QuestionSpec {
                                question: "Continuar?".into(),
                                options: vec!["Sim".into(), "Não".into()],
                                multi_select: false,
                            }],
                        },
                    );
                    let sub: flux_protocol::SubagentInfo =
                        serde_json::from_value(serde_json::json!({
                            "task_id": "sub_tab_1",
                            "parent_thread_id": "t1",
                            "child_thread_id": "child_tab_1",
                            "title": "Exec",
                            "role": "Executor",
                            "provider": "claude",
                            "isolation": "shared",
                            "status": "working",
                            "started_at": 100
                        }))
                        .unwrap();
                    s.subagents.insert("t1".into(), vec![sub]);
                    s.screens
                        .insert("t1".into(), crate::state::Screen::default());
                    cx.notify();
                });
                shell.orch_panel_for = Some(shell.current_orch_context(cx));
                shell.review_open = true;
                shell.review_auto_opened = true;
                cx.notify();
            });
            for _ in 0..2 {
                vcx.update(|window, _| window.refresh());
                vcx.run_until_parked();
            }

            // 1) Root + TERMINAL_CONTEXT real: Tab/Shift-Tab alcançam planner, nó e cancel individual,
            //    sem vazar teclas para PTY nem `pending_questions`, e Enter/Space cancela subagente.
            vcx.update(|window, app| {
                let fh = shell.read(app).orch_focus.planner.clone();
                window.focus(&fh, app);
                assert!(fh.is_focused(window));
                assert!(!shell.read(app).terminal_key_context_active(window, app));
            });
            let _ = shell.update(&mut vcx, |s, cx| {
                s.store.update(cx, |st, _| st.take_sent_messages())
            });
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            vcx.update(|window, app| {
                let node_fh = shell
                    .read(app)
                    .orch_focus
                    .subagents
                    .get("sub_tab_1")
                    .unwrap()
                    .clone();
                assert!(
                    node_fh.is_focused(window),
                    "Tab deve mover do planner para o nó do subagente"
                );
            });
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            vcx.update(|window, app| {
                let cancel_fh = shell
                    .read(app)
                    .orch_focus
                    .subagent_cancels
                    .get("sub_tab_1")
                    .unwrap()
                    .clone();
                assert!(
                    cancel_fh.is_focused(window),
                    "Tab deve alcançar o botão individual de cancelar"
                );
            });
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("shift-tab").unwrap());
            vcx.update(|window, app| {
                let node_fh = shell
                    .read(app)
                    .orch_focus
                    .subagents
                    .get("sub_tab_1")
                    .unwrap()
                    .clone();
                assert!(
                    node_fh.is_focused(window),
                    "Shift-Tab deve voltar para o nó"
                );
            });
            // Avança para cancel individual e envia Enter: deve disparar `acp.task_cancel`, não terminal/question.
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("enter").unwrap());
            let sent = shell.update(&mut vcx, |s, cx| {
                s.store.update(cx, |st, _| st.take_sent_messages())
            });
            assert!(
                sent.iter()
                    .any(|m| m["method"] == "acp.task_cancel"
                        && m["params"]["task_id"] == "sub_tab_1")
            );
            assert!(!sent.iter().any(|m| m["method"] == "terminal.input"));
            assert!(shell.read_with(&vcx, |s, app| {
                s.store.read(app).pending_questions.contains_key("t1")
            }));

            // 2) Desmontar painel Orch restaura foco para `shell.focus`.
            shell.update(&mut vcx, |shell, cx| {
                shell.clear_orch_override(cx);
                shell.review_open = false;
                shell.review_auto_opened = false;
                cx.notify();
            });
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            vcx.update(|window, app| {
                assert!(shell.read(app).focus.is_focused(window));
            });

            // 3) Ctrl+B em p2 quando p1 autoabriu (`review_auto_opened`) abre painel persistente para p2.
            shell.update(&mut vcx, |shell, cx| {
                shell.orch_panel_for = Some(OrchContext::Project("p1".into()));
                shell.review_open = true;
                shell.review_auto_opened = true;
                shell.prefs.review_open = false;
                shell.store.update(cx, |s, cx| s.select_tab("t2", cx));
                assert!(!shell.review_allowed_for_current(cx));
                shell.toggle_review(cx);
                assert!(shell.review_open);
                assert!(!shell.review_auto_opened);
                assert!(shell.review_allowed_for_current(cx));
                assert_eq!(shell.current_right_panel_mode(cx), RightPanelMode::Terminal);
                shell.persist_prefs(cx);
            });
            assert!(UiPrefs::load().review_open);

            // 4) `open_linked_thread(..., true)` atualiza `review_close_gen` e limpa `dock_active`.
            shell.update(&mut vcx, |shell, cx| {
                let place = shell.review_place.dock_place();
                shell.store.update(cx, |s, _| {
                    s.dock_active.insert(place, "plugin/block".into());
                });
                shell.review_open = false;
                shell.review_closing = true;
                shell.prefs.review_open = false;
            });
            let prev_close_gen = shell.read_with(&vcx, |s, _| s.review_close_gen);
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.open_linked_thread("t1", true, window, cx);
                    assert!(shell.review_open);
                    assert!(!shell.review_closing);
                    assert_ne!(shell.review_close_gen, prev_close_gen);
                    let place = shell.review_place.dock_place();
                    assert!(!shell.store.read(cx).dock_active.contains_key(&place));
                });
            });

            // 5) Mood inclui `pending_credentials` e `pending_worktrees`.
            shell.update(&mut vcx, |shell, cx| {
                shell.store.update(cx, |s, _| {
                    s.pending_questions.clear();
                    s.subagents.clear();
                    s.threads[0].state = flux_protocol::AgentState::Working;
                    s.pending_credentials.insert(
                        "t1".into(),
                        vec![flux_protocol::CredentialRequest {
                            request_id: "cred_1".into(),
                            thread_id: "t1".into(),
                            requested_by_task_id: None,
                            purpose: "Push".into(),
                            destination: "github.com".into(),
                            command: vec!["git".into(), "push".into()],
                            fields: vec![],
                            created_at: 100,
                            expires_at: 200,
                            status: flux_protocol::CredentialStatus::Pending,
                        }],
                    );
                });
                assert_eq!(shell.current_assistant_mood(cx), MascotMood::Attention);
                shell.store.update(cx, |s, _| {
                    s.pending_credentials.clear();
                    s.pending_worktrees.insert(
                        "t1".into(),
                        vec![flux_protocol::WorktreeApprovalRequest {
                            request_id: "wt_1".into(),
                            thread_id: "t1".into(),
                            title: "Nova wt".into(),
                            prompt: "Isolar".into(),
                            status: "pending".into(),
                            mode: "ask".into(),
                            created_at: 100,
                        }],
                    );
                });
                assert_eq!(shell.current_assistant_mood(cx), MascotMood::Attention);
            });

            // 6) Timer coordenado único (50ms / <= 20 FPS) + `Entity::cached`:
            //    Em GPUI 0.3.0, `cx.notify()` em uma entidade filha marca ancestrais sujos,
            //    então `assistant_mascot` + `orch_mascot` juntos devem gerar exatamente 1 `Shell::render`
            //    por tick (sem multiplicar por entidade), e desmontar views limpa `continuous_anim_task`.
            shell.update(&mut vcx, |shell, cx| {
                // Usa `Idle` para isolar o timer coordenado do `state-working-pulse` pré-existente (30 FPS).
                shell.store.update(cx, |s, _| {
                    for t in &mut s.threads {
                        t.state = flux_protocol::AgentState::Idle;
                    }
                });
                shell.assistant_open = true;
                shell.settings_open = false;
                shell.palette_open = false;
                shell.force_window_active = Some(true);
                shell.window_visible = true;
                shell.set_reduced_motion(false, cx);
                cx.notify();
            });
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            let shell_renders_before = shell.read_with(&vcx, |s, _| s.shell_render_count);
            let snap_count_before = shell.read_with(&vcx, |s, _| s.orch_snapshot_count.get());
            let mascot_ticks_before =
                shell.read_with(&vcx, |s, app| s.assistant_mascot.read(app).tick_count);
            let anim_ticks_before = shell.read_with(&vcx, |s, _| s.continuous_anim_ticks);
            vcx.background_executor
                .advance_clock(std::time::Duration::from_millis(60));
            vcx.run_until_parked();
            vcx.background_executor
                .advance_clock(std::time::Duration::from_millis(60));
            vcx.run_until_parked();
            let shell_renders_after = shell.read_with(&vcx, |s, _| s.shell_render_count);
            let snap_count_after = shell.read_with(&vcx, |s, _| s.orch_snapshot_count.get());
            let mascot_ticks_after =
                shell.read_with(&vcx, |s, app| s.assistant_mascot.read(app).tick_count);
            let anim_ticks_after = shell.read_with(&vcx, |s, _| s.continuous_anim_ticks);
            assert_eq!(mascot_ticks_after - mascot_ticks_before, 2);
            assert_eq!(anim_ticks_after - anim_ticks_before, 2);
            assert_eq!(
                shell_renders_after - shell_renders_before,
                2,
                "timer coordenado único deve gerar exatamente 1 Shell::render por tick"
            );
            assert_eq!(
                snap_count_after - snap_count_before,
                2,
                "orch_snapshot deve ser calculado apenas 1x por Shell::render (não 4x)"
            );

            // Desmonta todas as views animadas durante loop: timer limpa `None` e retoma ao remontar.
            shell.update(&mut vcx, |shell, _cx| {
                shell.assistant_open = false;
                shell.orch_panel_for = None;
                shell.review_open = false;
                // Não chama `sync_continuous_animations` aqui para exercitar o caminho `!ticked`.
            });
            vcx.background_executor
                .advance_clock(std::time::Duration::from_millis(60));
            vcx.run_until_parked();
            assert!(
                shell.read_with(&vcx, |s, _| s.continuous_anim_task.is_none()),
                "timer deve ser limpo quando ticked == false"
            );
            // Remontar retoma imediatamente.
            shell.update(&mut vcx, |shell, cx| {
                shell.assistant_open = true;
                cx.notify();
            });
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            assert!(shell.read_with(&vcx, |s, _| s.continuous_anim_task.is_some()));
            shell.update(&mut vcx, |shell, cx| shell.set_reduced_motion(true, cx));
        });
        let _ = std::fs::remove_file(&prefs_path);
    }

    #[gpui::test]
    fn neon_review_f6c55f4_surfaces_root_bindings_drop_focus_and_toggle_coherence(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::blocks::mascot::MascotMood;
        use crate::blocks::orchestration::{OrchDotTone, SynthState};
        use crate::shell::{OrchContext, right_panel::RightPanelMode};
        use gpui_kit::{AppContext, Entity, KeyBinding, NoAction, base::Root, px, size};

        cx.update(|cx| {
            gpui_kit::init(cx);
            // Mesmos keybindings reais do `main.rs`.
            cx.bind_keys(
                ["tab", "shift-tab", "escape"]
                    .map(|key| KeyBinding::new(key, NoAction {}, Some(super::TERMINAL_CONTEXT))),
            );
        });

        let prefs_path = std::env::temp_dir().join(format!(
            "flux-neon-f6c55f4-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        crate::prefs::with_test_path(prefs_path.clone(), || {
            let shell_slot: std::rc::Rc<std::cell::RefCell<Option<Entity<Shell>>>> =
                std::rc::Rc::new(std::cell::RefCell::new(None));
            let slot_clone = shell_slot.clone();
            let win_handle = cx.open_window(size(px(1280.), px(820.)), move |window, cx| {
                let s = cx.new(|cx| Shell::new(window, cx));
                *slot_clone.borrow_mut() = Some(s.clone());
                Root::new(s, window, cx)
            });
            let shell = shell_slot.borrow().clone().unwrap();
            let mut vcx = gpui::VisualTestContext::from_window(win_handle.into(), cx);
            let win = vcx.windows()[0];

            shell.update(&mut vcx, |shell, cx| {
                shell.set_reduced_motion(true, cx);
                shell.force_window_active = Some(true);
                shell.window_visible = true;
                shell.review_open = true;
                shell.store.update(cx, |s, cx| {
                    s.connected = true;
                    s.projects = vec![
                        flux_protocol::Project {
                            id: "p1".into(),
                            name: "Um".into(),
                            root_path: "/tmp/p1".into(),
                        },
                        flux_protocol::Project {
                            id: "p2".into(),
                            name: "Dois".into(),
                            root_path: "/tmp/p2".into(),
                        },
                    ];
                    s.workspaces = vec![
                        flux_protocol::Workspace {
                            id: "ws1".into(),
                            project_id: "p1".into(),
                            name: "main".into(),
                            path: "/tmp/p1".into(),
                            branch: Some("main".into()),
                            is_worktree: false,
                        },
                        flux_protocol::Workspace {
                            id: "ws2".into(),
                            project_id: "p2".into(),
                            name: "main".into(),
                            path: "/tmp/p2".into(),
                            branch: Some("main".into()),
                            is_worktree: false,
                        },
                    ];
                    s.threads = vec![
                        flux_protocol::Thread {
                            id: "t1".into(),
                            workspace_id: "ws1".into(),
                            provider_id: "antigravity".into(),
                            title: "T1".into(),
                            state: flux_protocol::AgentState::Idle,
                            mode: "ask".into(),
                        },
                        flux_protocol::Thread {
                            id: "t2".into(),
                            workspace_id: "ws2".into(),
                            provider_id: "antigravity".into(),
                            title: "T2".into(),
                            state: flux_protocol::AgentState::Idle,
                            mode: "ask".into(),
                        },
                    ];
                    s.terminals = vec![flux_protocol::TerminalInfo {
                        id: "login-1".into(),
                        workspace_id: None,
                        title: "login".into(),
                        cwd: "/tmp".into(),
                        state: flux_protocol::AgentState::Working,
                        exit_code: None,
                        message: None,
                    }];
                    s.official = vec![flux_protocol::OfficialPlugin {
                        id: "browser".into(),
                        name: "Navegador".into(),
                        supported: true,
                        installed: true,
                        enabled: true,
                        engine: "chrome".into(),
                        engines: vec!["chrome".into()],
                        enabled_engines: vec!["chrome".into()],
                        ..flux_protocol::OfficialPlugin::default()
                    }];
                    s.subagents.insert(
                        "t1".into(),
                        vec![flux_protocol::SubagentInfo {
                            task_id: "sub_drop".into(),
                            parent_thread_id: "t1".into(),
                            child_thread_id: "child_drop".into(),
                            provider: "antigravity".into(),
                            model: Some("gemini-3".into()),
                            effort: None,
                            role: "Exec".into(),
                            title: "Sub".into(),
                            isolation: "shared".into(),
                            worktree_path: None,
                            project_id: None,
                            status: flux_protocol::SubagentStatus::Working,
                            last_action: Some("Rodando".into()),
                            summary: None,
                            error: None,
                            started_at: 10,
                            finished_at: None,
                            context_used: None,
                            context_size: None,
                        }],
                    );
                    s.select_tab("t1", cx);
                });
            });
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();

            // 1) Picker Tab/Shift-Tab real sob Root + TERMINAL_CONTEXT.
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.clear_orch_override(cx);
                    shell.right_panel_picker_for = Some("p1".into());
                    shell.right_panel_focus.pick_files.focus(window, cx);
                    assert_eq!(shell.current_right_panel_mode(cx), RightPanelMode::Picker);
                    assert!(!shell.terminal_key_context_active(window, cx));
                });
            });
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            vcx.update(|window, app| {
                assert!(
                    shell
                        .read(app)
                        .right_panel_focus
                        .pick_browser
                        .is_focused(window)
                );
            });
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("shift-tab").unwrap());
            vcx.update(|window, app| {
                assert!(
                    shell
                        .read(app)
                        .right_panel_focus
                        .pick_files
                        .is_focused(window)
                );
            });

            // 2) Página viva do navegador remoto ativa TERMINAL_CONTEXT e recebe Tab/Shift-Tab/Escape remotos.
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.set_right_panel_mode(RightPanelMode::Browser, window, cx);
                    shell.browser_focus.focus(window, cx);
                    assert!(shell.terminal_key_context_active(window, cx));
                });
            });
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            vcx.update(|window, app| {
                assert!(
                    shell.read(app).browser_focus.is_focused(window),
                    "Tab deve permanecer na página remota do navegador"
                );
            });

            // 3) Login terminal em Configurações ativa TERMINAL_CONTEXT e recebe Tab SOMENTE em Provedores.
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.settings_open = true;
                    shell.settings_section = crate::shell::SettingsSection::Appearance;
                    shell.store.update(cx, |s, _| {
                        s.login_terminal = Some("login-1".into());
                        s.screens
                            .insert("login-1".into(), crate::state::Screen::default());
                        let _ = s.take_sent_messages();
                    });
                    shell.focus.focus(window, cx);
                    assert!(
                        !shell.terminal_key_context_active(window, cx),
                        "fora de Provedores login_terminal não deve capturar teclas"
                    );
                    shell.settings_section = crate::shell::SettingsSection::Providers;
                    assert!(shell.terminal_key_context_active(window, cx));
                });
            });
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            let login_sent = shell.update(&mut vcx, |s, cx| {
                s.store.update(cx, |st, _| st.take_sent_messages())
            });
            assert!(
                login_sent
                    .iter()
                    .any(|m| { m["method"] == "terminal.input" && m["params"]["id"] == "login-1" }),
                "Tab deve ir para PTY do login terminal em Provedores"
            );

            // 4) Close modal bloqueia Tab/browser_key e fecha com Escape sob Root restaurando foco.
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.settings_open = false;
                    shell.store.update(cx, |s, _| s.login_terminal = None);
                    shell.close_modal_open = true;
                    shell.close_modal_focus.focus(window, cx);
                    assert!(!shell.terminal_key_context_active(window, cx));
                    let _ = shell.store.update(cx, |s, _| s.take_sent_messages());
                });
            });
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            vcx.update(|window, app| {
                assert!(
                    shell.read(app).close_modal_focus.is_focused(window),
                    "Tab não deve escapar de close_modal_focus"
                );
                assert!(shell.read(app).close_modal_open);
            });
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("escape").unwrap());
            vcx.update(|window, app| {
                assert!(!shell.read(app).close_modal_open);
                assert!(shell.read(app).focus.is_focused(window));
            });

            // 4b) `open_orch_panel`, `open_linked_thread` e `toggle_review` fecham Configurações e limpam `login_terminal`.
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.settings_open = true;
                    shell.settings_section = crate::shell::SettingsSection::Providers;
                    shell
                        .store
                        .update(cx, |s, _| s.login_terminal = Some("login-1".into()));
                    shell.open_orch_panel(window, cx);
                    assert!(!shell.settings_open);
                    assert!(shell.store.read(cx).login_terminal.is_none());

                    shell.settings_open = true;
                    shell
                        .store
                        .update(cx, |s, _| s.login_terminal = Some("login-1".into()));
                    shell.open_linked_thread("t2", true, window, cx);
                    assert!(!shell.settings_open);
                    assert!(shell.store.read(cx).login_terminal.is_none());

                    shell.settings_open = true;
                    shell
                        .store
                        .update(cx, |s, _| s.login_terminal = Some("login-1".into()));
                    shell.toggle_review(cx);
                    assert!(!shell.settings_open);
                    assert!(shell.store.read(cx).login_terminal.is_none());
                    assert!(shell.right_panel_visible_on_top(cx));

                    // `PaletteAction::ToggleReview` sob `settings_open` também fecha `settings` via `close_settings`.
                    shell.settings_open = true;
                    shell
                        .store
                        .update(cx, |s, _| s.login_terminal = Some("login-1".into()));
                    shell.run_palette_action(crate::shell::PaletteAction::ToggleReview, window, cx);
                    assert!(!shell.settings_open);
                    assert!(shell.store.read(cx).login_terminal.is_none());

                    // `login_terminal` funciona mesmo com `assistant_open == true`.
                    shell.assistant_open = true;
                    shell.settings_open = true;
                    shell.settings_section = crate::shell::SettingsSection::Providers;
                    shell.store.update(cx, |s, _| {
                        s.login_terminal = Some("login-1".into());
                        s.screens
                            .insert("login-1".into(), crate::state::Screen::default());
                        let _ = s.take_sent_messages();
                    });
                    shell.focus.focus(window, cx);
                    assert!(shell.terminal_key_context_active(window, cx));
                    shell.store.update(cx, |s, cx| s.select_tab("t1", cx));
                });
            });
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            vcx.dispatch_keystroke(win, gpui::Keystroke::parse("tab").unwrap());
            let login_assist_sent = shell.update(&mut vcx, |s, cx| {
                s.store.update(cx, |st, _| st.take_sent_messages())
            });
            assert!(
                login_assist_sent
                    .iter()
                    .any(|m| { m["method"] == "terminal.input" && m["params"]["id"] == "login-1" }),
                "login_terminal deve receber Tab mesmo com assistant_open == true"
            );
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.assistant_open = false;
                    shell.close_settings(cx);
                    let before = shell.orch_snapshot_count.get();
                    shell.clear_orch_override(cx);
                    assert_eq!(
                        shell.orch_snapshot_count.get(),
                        before,
                        "clear_orch_override não deve reconstruir OrchSnapshot"
                    );
                    let _ = window;
                });
            });

            // 5) Foco em `subagent_cancels` / `subagents` recupera para `shell.focus` ANTES do drop.
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.open_orch_panel(window, cx);
                    let snap = shell.orch_snapshot(cx);
                    let _ = shell.orch_focus.sync_handles(&snap, window, cx);
                    let cfh = shell
                        .orch_focus
                        .subagent_cancels
                        .get("sub_drop")
                        .unwrap()
                        .clone();
                    cfh.focus(window, cx);
                    assert!(cfh.is_focused(window));
                    // Subagente conclui → handle de cancel será removido em `sync_handles`.
                    shell.store.update(cx, |s, cx| {
                        s.subagents.get_mut("t1").unwrap()[0].status =
                            flux_protocol::SubagentStatus::Completed;
                        cx.notify();
                    });
                });
            });
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
            vcx.update(|window, app| {
                let sh = shell.read(app);
                assert!(!sh.orch_focus.subagent_cancels.contains_key("sub_drop"));
                assert!(
                    sh.focus.is_focused(window),
                    "foco deve recuperar para shell.focus quando orch-cancel é removido"
                );
            });

            // 6) `orch_mascot` / `dot_tone` / `pill_text` / `can_dismiss` refletem `SynthState` pai e pending approval.
            shell.update(&mut vcx, |shell, cx| {
                shell.store.update(cx, |s, _| {
                    s.threads[0].state = flux_protocol::AgentState::Working;
                });
                let snap = shell.orch_snapshot(cx);
                assert_eq!(snap.synth_state, SynthState::Synthesizing);
                assert_eq!(snap.mascot_mood(), MascotMood::Thinking);
                assert_eq!(snap.dot_tone(), OrchDotTone::Active);
                assert!(!snap.can_dismiss());

                s_set_pending_q(shell, cx, "t1");
                let snap_q = shell.orch_snapshot(cx);
                assert_eq!(snap_q.synth_state, SynthState::WaitingUser);
                assert_eq!(snap_q.mascot_mood(), MascotMood::Attention);
                assert_eq!(snap_q.dot_tone(), OrchDotTone::Attention);
                assert!(!snap_q.can_dismiss());
            });

            // 7) `right_panel_visible_on_top` (usado no `review-toggle`) é falso em p2 após auto-open de p1
            //    e falso em `settings_open`; `open_orch_panel` fecha `settings_open`.
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.orch_panel_for = Some(OrchContext::Project("p1".into()));
                    shell.review_open = true;
                    shell.review_auto_opened = true;
                    shell.settings_open = false;
                    shell.store.update(cx, |s, cx| s.select_tab("t2", cx));
                    assert!(!shell.right_panel_visible_on_top(cx));

                    shell.store.update(cx, |s, cx| s.select_tab("t1", cx));
                    assert!(shell.right_panel_visible_on_top(cx));

                    shell.settings_open = true;
                    assert!(!shell.right_panel_visible_on_top(cx));

                    shell.open_orch_panel(window, cx);
                    assert!(!shell.settings_open);
                    assert!(shell.right_panel_visible_on_top(cx));
                });
            });
        });
        let _ = std::fs::remove_file(&prefs_path);
    }

    fn s_set_pending_q(shell: &mut Shell, cx: &mut gpui::Context<Shell>, tid: &str) {
        shell.store.update(cx, |s, _| {
            s.pending_questions.insert(
                tid.into(),
                flux_protocol::QuestionRequest {
                    request_id: "q_synth".into(),
                    thread_id: tid.into(),
                    questions: vec![flux_protocol::QuestionSpec {
                        question: "Confirma?".into(),
                        options: vec!["Sim".into(), "Não".into()],
                        multi_select: false,
                    }],
                },
            );
        });
    }
}

#[cfg(test)]
mod input_guard_tests {
    use super::{PaletteAction, SettingsSection, Shell, right_panel::RightPanelMode};
    use gpui_kit::{AppContext, Entity, KeyBinding, NoAction, base::Root, px, size};

    /// Shell real sob `Root`, com os bindings do `main.rs` e `ui.json` temporário.
    fn with_shell(
        name: &str,
        cx: &mut gpui::TestAppContext,
        test: impl FnOnce(&Entity<Shell>, &mut gpui::VisualTestContext),
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.bind_keys(
                ["tab", "shift-tab", "escape"]
                    .map(|key| KeyBinding::new(key, NoAction {}, Some(super::TERMINAL_CONTEXT))),
            );
        });
        let prefs_path = std::env::temp_dir().join(format!(
            "flux-guard-{name}-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        crate::prefs::with_test_path(prefs_path.clone(), || {
            let slot = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<Shell>>));
            let out = slot.clone();
            let window = cx.open_window(size(px(1280.), px(820.)), move |window, cx| {
                let shell = cx.new(|cx| Shell::new(window, cx));
                *out.borrow_mut() = Some(shell.clone());
                Root::new(shell, window, cx)
            });
            let shell = slot.borrow().clone().unwrap();
            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            shell.update(&mut vcx, |shell, cx| {
                shell.set_reduced_motion(true, cx);
                shell.store.update(cx, |s, cx| {
                    s.connected = true;
                    s.projects = vec![flux_protocol::Project {
                        id: "p1".into(),
                        name: "Um".into(),
                        root_path: "/tmp/p1".into(),
                    }];
                    s.workspaces = vec![flux_protocol::Workspace {
                        id: "ws1".into(),
                        project_id: "p1".into(),
                        name: "main".into(),
                        path: "/tmp/p1".into(),
                        branch: Some("main".into()),
                        is_worktree: false,
                    }];
                    s.threads = vec![flux_protocol::Thread {
                        id: "t1".into(),
                        workspace_id: "ws1".into(),
                        provider_id: "antigravity".into(),
                        title: "T1".into(),
                        state: flux_protocol::AgentState::Idle,
                        mode: "ask".into(),
                    }];
                    s.workspace = Some("ws1".into());
                    s.select_tab("t1", cx);
                    s.chats.insert("t1".into(), crate::state::Chat::default());
                    s.screens
                        .insert("t1".into(), crate::state::Screen::default());
                    cx.notify();
                });
            });
            draw(&mut vcx);
            test(&shell, &mut vcx);
        });
        let _ = std::fs::remove_file(&prefs_path);
    }

    fn draw(vcx: &mut gpui::VisualTestContext) {
        for _ in 0..2 {
            vcx.update(|window, _| window.refresh());
            vcx.run_until_parked();
        }
    }

    fn press(vcx: &mut gpui::VisualTestContext, key: &'static str) {
        let window = vcx.windows()[0];
        vcx.dispatch_keystroke(window, gpui::Keystroke::parse(key).unwrap());
        vcx.run_until_parked();
    }

    fn ask(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext) {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, cx| {
                s.pending_questions.insert(
                    "t1".into(),
                    flux_protocol::QuestionRequest {
                        request_id: "q1".into(),
                        thread_id: "t1".into(),
                        questions: vec![flux_protocol::QuestionSpec {
                            question: "Continuar?".into(),
                            options: vec!["Sim".into(), "Não".into()],
                            multi_select: false,
                        }],
                    },
                );
                cx.notify();
            });
            cx.notify();
        });
        draw(vcx);
    }

    fn sent(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext) -> Vec<serde_json::Value> {
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, _| s.take_sent_messages())
        })
    }

    /// A pergunta segue intocada e nada chegou ao PTY.
    fn assert_no_leak(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext, key: &'static str) {
        let messages = sent(shell, vcx);
        let draft = shell.read_with(vcx, |s, app| {
            s.store
                .read(app)
                .pending_questions
                .contains_key("t1")
                .then(|| {
                    s.question_drafts
                        .get("t1")
                        .map(|d| (d.state.cursor, d.state.selected.clone()))
                })
        });
        eprintln!("tecla={key} draft={draft:?} enviado={messages:?}");
        assert_eq!(
            draft,
            Some(Some((0, vec![Vec::new()]))),
            "{key} vazou para pending_questions"
        );
        assert!(
            !messages.iter().any(|m| m["method"] == "terminal.input"),
            "{key} vazou para o PTY"
        );
    }

    #[gpui::test]
    fn model_search_keys_stay_in_the_input(cx: &mut gpui::TestAppContext) {
        with_shell("model", cx, |shell, vcx| {
            ask(shell, vcx);
            shell.update(vcx, |shell, cx| {
                shell.open_config = Some(("t1".into(), "__model__".into()));
                cx.notify();
            });
            draw(vcx);
            for key in ["down", "1", "enter", "tab", "escape"] {
                // `tab` move o foco: cada tecla parte do campo de busca.
                vcx.update(|window, app| {
                    shell.update(app, |shell, cx| {
                        shell
                            .model_search
                            .update(cx, |input, cx| input.focus(window, cx));
                    });
                });
                draw(vcx);
                sent(shell, vcx);
                press(vcx, key);
                assert_no_leak(shell, vcx, key);
            }
        });
    }

    #[gpui::test]
    fn tab_rename_keys_stay_in_the_input(cx: &mut gpui::TestAppContext) {
        with_shell("rename", cx, |shell, vcx| {
            for with_question in [true, false] {
                if with_question {
                    ask(shell, vcx);
                } else {
                    shell.update(vcx, |shell, cx| {
                        shell.store.update(cx, |s, _| s.pending_questions.clear());
                        cx.notify();
                    });
                    draw(vcx);
                    assert!(shell.read_with(vcx, |s, _| s.question_drafts.is_empty()));
                }
                for key in ["down", "1", "tab", "escape", "enter"] {
                    vcx.update(|window, app| {
                        shell.update(app, |shell, cx| {
                            shell.renaming_tab = Some("t1".into());
                            shell.rename_tab_input.update(cx, |input, cx| {
                                input.set_value("Novo", window, cx);
                                input.focus(window, cx);
                            });
                            cx.notify();
                        });
                    });
                    draw(vcx);
                    sent(shell, vcx);
                    press(vcx, key);
                    if with_question {
                        assert_no_leak(shell, vcx, key);
                    } else {
                        let messages = sent(shell, vcx);
                        eprintln!("sem pergunta tecla={key} enviado={messages:?}");
                        assert!(
                            !messages.iter().any(|m| m["method"] == "terminal.input"),
                            "{key} vazou para o PTY"
                        );
                    }
                }
            }
        });
    }

    fn arm_login(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext) {
        shell.update(vcx, |shell, cx| {
            shell.open_settings(cx);
            shell.settings_section = SettingsSection::Providers;
            shell.store.update(cx, |s, cx| {
                s.login_terminal = Some("login-1".into());
                cx.notify();
            });
        });
        draw(vcx);
    }

    fn assert_left_settings(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext, via: &str) {
        let (open, login) = shell.read_with(vcx, |s, app| {
            (s.settings_open, s.store.read(app).login_terminal.clone())
        });
        eprintln!("saída={via} settings_open={open} login_terminal={login:?}");
        assert!(!open, "{via} não saiu de Configurações");
        assert_eq!(login, None, "{via} deixou login_terminal órfão");
    }

    #[gpui::test]
    fn every_settings_exit_closes_the_login_terminal(cx: &mut gpui::TestAppContext) {
        with_shell("settings", cx, |shell, vcx| {
            let palette = [
                PaletteAction::NewChat,
                PaletteAction::NewTerminal,
                PaletteAction::ToggleSplit,
                PaletteAction::SelectWorkspace("ws1".into()),
                PaletteAction::SelectTab("t1".into()),
                PaletteAction::OpenFile("a.txt".into()),
                PaletteAction::OpenPluginBlock {
                    plugin_id: "x".into(),
                    block_id: "y".into(),
                },
            ];
            for (at, action) in palette.into_iter().enumerate() {
                arm_login(shell, vcx);
                vcx.update(|window, app| {
                    shell.update(app, |shell, cx| {
                        shell.run_palette_action(action, window, cx)
                    });
                });
                assert_left_settings(shell, vcx, &format!("palette #{at}"));
            }
            for (action, payload) in [
                (
                    "workspace.select",
                    serde_json::json!({"workspace_id": "ws1"}),
                ),
                ("tab.select", serde_json::json!({"tab_id": "t1"})),
                ("tab.new", serde_json::json!({})),
                ("pane.split", serde_json::json!({})),
            ] {
                arm_login(shell, vcx);
                vcx.update(|window, app| {
                    shell.update(app, |shell, cx| {
                        shell.store.update(cx, |s, _| {
                            s.pending_app_actions.push((action.into(), payload));
                        });
                        shell.drain_plugin_app_actions(window, cx);
                    });
                });
                assert_left_settings(shell, vcx, action);
            }
            shell.update(vcx, |shell, cx| {
                shell.store.update(cx, |s, cx| s.select_tab("t1", cx));
            });
            for selector in ["tab-t1", "flux-assistant-entry"] {
                arm_login(shell, vcx);
                let bounds = vcx.debug_bounds(selector).expect(selector);
                vcx.simulate_click(bounds.center(), gpui::Modifiers::none());
                vcx.run_until_parked();
                assert_left_settings(shell, vcx, selector);
            }
        });
    }

    #[gpui::test]
    fn browser_page_drops_terminal_context_under_modals(cx: &mut gpui::TestAppContext) {
        with_shell("browser", cx, |shell, vcx| {
            shell.update(vcx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    s.official = vec![flux_protocol::OfficialPlugin {
                        id: "browser".into(),
                        name: "Navegador".into(),
                        supported: true,
                        installed: true,
                        enabled: true,
                        engine: "chrome".into(),
                        engines: vec!["chrome".into()],
                        enabled_engines: vec!["chrome".into()],
                        ..Default::default()
                    }];
                    cx.notify();
                });
            });
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.set_right_panel_mode(RightPanelMode::Browser, window, cx);
                    shell.open_review(cx);
                    shell.browser_focus.focus(window, cx);
                });
            });
            draw(vcx);
            let terminal = |vcx: &mut gpui::VisualTestContext| {
                vcx.update(|window, _| {
                    let stack = window.context_stack();
                    eprintln!("context_stack={stack:?}");
                    stack.iter().any(|c| c.contains(super::TERMINAL_CONTEXT))
                })
            };
            assert!(terminal(vcx), "página viva deve ter TERMINAL_CONTEXT");
            shell.update(vcx, |shell, cx| {
                shell.usage_open = true;
                cx.notify();
            });
            draw(vcx);
            vcx.update(|window, app| assert!(shell.read(app).browser_focus.is_focused(window)));
            assert!(!terminal(vcx), "modal não pode manter TERMINAL_CONTEXT");
        });
    }

    /// Depois que o campo some da tela, a pergunta e o PTY voltam a receber teclas.
    fn assert_keys_return(
        shell: &Entity<Shell>,
        vcx: &mut gpui::VisualTestContext,
        terminal: &'static str,
        via: &str,
    ) {
        draw(vcx);
        vcx.update(|window, app| {
            assert!(
                shell.read(app).focus.is_focused(window),
                "{via}: foco órfão"
            );
        });
        shell.update(vcx, |shell, cx| {
            shell.store.update(cx, |s, _| s.pending_questions.clear());
            cx.notify();
        });
        draw(vcx);
        sent(shell, vcx);
        press(vcx, "down");
        let messages = sent(shell, vcx);
        eprintln!("{via}: PTY recebeu {messages:?}");
        assert!(
            messages
                .iter()
                .any(|m| m["method"] == "terminal.input" && m["params"]["id"] == terminal),
            "{via}: PTY bloqueado"
        );
    }

    fn assert_question_answers(
        shell: &Entity<Shell>,
        vcx: &mut gpui::VisualTestContext,
        via: &str,
    ) {
        draw(vcx);
        ask(shell, vcx);
        press(vcx, "down");
        let cursor = shell.read_with(vcx, |s, _| s.question_drafts["t1"].state.cursor);
        eprintln!("{via}: cursor da pergunta={cursor}");
        assert_eq!(cursor, 1, "{via}: pergunta bloqueada");
    }

    fn focus_model_search(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext) {
        vcx.update(|_, app| {
            shell.update(app, |shell, cx| {
                shell.open_config = Some(("t1".into(), "__model__".into()));
                cx.notify();
            });
        });
        draw(vcx);
        vcx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell
                    .model_search
                    .update(cx, |input, cx| input.focus(window, cx));
            });
        });
        draw(vcx);
    }

    fn start_rename(shell: &Entity<Shell>, vcx: &mut gpui::VisualTestContext) {
        vcx.update(|window, app| {
            shell.update(app, |shell, cx| {
                shell.renaming_tab = Some("t1".into());
                shell
                    .rename_tab_input
                    .update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
            });
        });
        draw(vcx);
    }

    #[gpui::test]
    fn diff_card_commit_form_sends_the_action(cx: &mut gpui::TestAppContext) {
        with_shell("git-card", cx, |shell, vcx| {
            shell.update(vcx, |shell, cx| {
                shell.prefs.diff_card_open = true;
                shell.store.update(cx, |s, cx| {
                    s.ui_privileged = true;
                    s.ws_status = std::sync::Arc::new(flux_protocol::WorkspaceStatus {
                        branch: Some("main".into()),
                        changes: vec![flux_protocol::FileChange {
                            path: "a.rs".into(),
                            status: "M".into(),
                            unpushed: false,
                        }],
                        unpushed_commits: 0,
                    });
                    let ws = s.focused_workspace().expect("workspace");
                    s.git.entry(ws).or_default().flow = Some(flux_protocol::GitFlow {
                        branch: Some("main".into()),
                        default_branch: Some("main".into()),
                        ..Default::default()
                    });
                    cx.notify();
                });
            });
            draw(vcx);
            let click = |vcx: &mut gpui::VisualTestContext, id: &'static str| {
                let bounds = vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
                vcx.simulate_click(bounds.center(), Default::default());
                draw(vcx);
            };
            click(vcx, "git-commit");
            vcx.simulate_input("ui: teste");
            click(vcx, "git-commit-confirm");
            shell.read_with(vcx, |s, cx| {
                let panel = s.store.read(cx).git_panel().expect("painel");
                assert_eq!(panel.busy, Some("Fazendo commit…"));
                assert_eq!(s.commit_message.read(cx).value().as_ref(), "ui: teste");
            });
        });
    }

    #[gpui::test]
    fn missing_git_identity_is_asked_inside_the_card(cx: &mut gpui::TestAppContext) {
        with_shell("git-identity", cx, |shell, vcx| {
            shell.update(vcx, |shell, cx| {
                shell.prefs.diff_card_open = true;
                shell.store.update(cx, |s, cx| {
                    s.ui_privileged = true;
                    s.ws_status = std::sync::Arc::new(flux_protocol::WorkspaceStatus {
                        branch: Some("main".into()),
                        changes: vec![flux_protocol::FileChange {
                            path: "a.rs".into(),
                            status: "M".into(),
                            unpushed: false,
                        }],
                        unpushed_commits: 0,
                    });
                    let ws = s.focused_workspace().expect("workspace");
                    s.git.entry(ws).or_default().flow = Some(flux_protocol::GitFlow {
                        missing_identity: Some(flux_protocol::Identity {
                            name: "Ana".into(),
                            email: "42+ana@users.noreply.github.com".into(),
                        }),
                        ..Default::default()
                    });
                    cx.notify();
                });
            });
            draw(vcx);
            for id in ["git-commit", "git-identity-save"] {
                let bounds = vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id}"));
                vcx.simulate_click(bounds.center(), Default::default());
                draw(vcx);
            }
            shell.read_with(vcx, |s, cx| {
                let panel = s.store.read(cx).git_panel().expect("painel");
                assert_eq!(panel.busy, Some("Salvando…"));
                assert_eq!(s.identity_name.read(cx).value().as_ref(), "Ana");
            });
        });
    }

    #[gpui::test]
    fn right_click_on_tab_offers_rename(cx: &mut gpui::TestAppContext) {
        with_shell("tab-menu", cx, |shell, vcx| {
            let right_click = |vcx: &mut gpui::VisualTestContext| {
                let tab = vcx.debug_bounds("tab-t1").expect("aba t1");
                vcx.simulate_mouse_down(tab.center(), gpui::MouseButton::Right, Default::default());
                vcx.simulate_mouse_up(tab.center(), gpui::MouseButton::Right, Default::default());
                draw(vcx);
            };
            right_click(vcx);
            press(vcx, "escape");
            assert!(shell.read_with(vcx, |s, _| s.tab_menu.is_none()));

            right_click(vcx);
            let item = vcx.debug_bounds("tab-menu-rename").expect("item Renomear");
            vcx.simulate_click(item.center(), Default::default());
            draw(vcx);
            shell.read_with(vcx, |s, _| {
                assert!(s.tab_menu.is_none());
                assert_eq!(s.renaming_tab.as_deref(), Some("t1"));
            });
        });
    }

    #[gpui::test]
    fn closing_the_model_popover_restores_keys(cx: &mut gpui::TestAppContext) {
        with_shell("model-close", cx, |shell, vcx| {
            let close = |vcx: &mut gpui::VisualTestContext| {
                shell.update(vcx, |shell, cx| {
                    shell.open_config = None;
                    cx.notify();
                });
            };
            focus_model_search(shell, vcx);
            close(vcx);
            assert_question_answers(shell, vcx, "popover fechado");
            focus_model_search(shell, vcx);
            close(vcx);
            assert_keys_return(shell, vcx, "t1", "popover fechado");
        });
    }

    #[gpui::test]
    fn leaving_a_focused_input_behind_restores_keys(cx: &mut gpui::TestAppContext) {
        with_shell("switch", cx, |shell, vcx| {
            shell.update(vcx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    s.workspaces.push(flux_protocol::Workspace {
                        id: "ws2".into(),
                        project_id: "p1".into(),
                        name: "outro".into(),
                        path: "/tmp/p2".into(),
                        branch: None,
                        is_worktree: true,
                    });
                    s.terminals.push(flux_protocol::TerminalInfo {
                        id: "term-2".into(),
                        workspace_id: Some("ws2".into()),
                        title: "zsh".into(),
                        cwd: "/tmp/p2".into(),
                        state: flux_protocol::AgentState::Idle,
                        exit_code: None,
                        message: None,
                    });
                    s.screens
                        .insert("term-2".into(), crate::state::Screen::default());
                    cx.notify();
                });
            });
            let select = |vcx: &mut gpui::VisualTestContext, id: &'static str| {
                shell.update(vcx, |shell, cx| {
                    shell.store.update(cx, |s, cx| s.select_tab(id, cx));
                    cx.notify();
                });
                draw(vcx);
            };
            focus_model_search(shell, vcx);
            select(vcx, "term-2");
            assert_keys_return(shell, vcx, "term-2", "troca de aba com busca aberta");

            shell.update(vcx, |shell, _| shell.open_config = None);
            select(vcx, "t1");
            start_rename(shell, vcx);
            select(vcx, "term-2");
            assert_keys_return(shell, vcx, "term-2", "troca de aba renomeando");
            assert!(shell.read_with(vcx, |s, _| s.renaming_tab.is_none()));

            for key in ["escape", "enter"] {
                select(vcx, "t1");
                // A troca de aba descarta a tela oculta: recria para o controle do PTY.
                shell.update(vcx, |shell, cx| {
                    shell.store.update(cx, |s, _| {
                        s.screens
                            .insert("t1".into(), crate::state::Screen::default());
                    });
                });
                start_rename(shell, vcx);
                press(vcx, key);
                assert_question_answers(shell, vcx, key);
                assert_keys_return(shell, vcx, "t1", key);
            }
        });
    }

    #[gpui::test]
    fn sidebar_terminal_drops_terminal_context_under_modals(cx: &mut gpui::TestAppContext) {
        with_shell("sidebar-term", cx, |shell, vcx| {
            vcx.update(|window, app| {
                shell.update(app, |shell, cx| {
                    shell.store.update(cx, |s, cx| {
                        s.terminals.push(flux_protocol::TerminalInfo {
                            id: "side-1".into(),
                            workspace_id: Some("ws1".into()),
                            title: "zsh".into(),
                            cwd: "/tmp/p1".into(),
                            state: flux_protocol::AgentState::Idle,
                            exit_code: None,
                            message: None,
                        });
                        s.sidebar_terminals.insert("ws1".into(), "side-1".into());
                        s.active_sidebar_terminal = Some("side-1".into());
                        s.screens
                            .insert("side-1".into(), crate::state::Screen::default());
                        cx.notify();
                    });
                    shell.set_right_panel_mode(RightPanelMode::Terminal, window, cx);
                    shell.open_review(cx);
                });
            });
            draw(vcx);
            vcx.update(|window, app| {
                let focus = shell.read(app).sidebar_terminal_focus.clone();
                focus.focus(window, app);
            });
            draw(vcx);
            let terminal = |vcx: &mut gpui::VisualTestContext| {
                vcx.update(|window, _| {
                    let stack = window.context_stack();
                    eprintln!("context_stack={stack:?}");
                    stack.iter().any(|c| c.contains(super::TERMINAL_CONTEXT))
                })
            };
            assert!(terminal(vcx), "terminal lateral deve ter TERMINAL_CONTEXT");
            shell.update(vcx, |shell, cx| {
                shell.usage_open = true;
                cx.notify();
            });
            draw(vcx);
            vcx.update(|window, app| {
                assert!(shell.read(app).sidebar_terminal_focus.is_focused(window));
            });
            assert!(!terminal(vcx), "modal não pode manter TERMINAL_CONTEXT");
        });
    }

    #[gpui::test]
    fn environment_chip_opens_the_card_with_the_project_places(cx: &mut gpui::TestAppContext) {
        with_shell("env-card", cx, |shell, vcx| {
            shell.update(vcx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    s.workspaces[0].branch = Some("main".into());
                    cx.notify();
                });
            });
            draw(vcx);
            assert!(vcx.debug_bounds("env-card").is_none());
            let chip = vcx.debug_bounds("env-chip").expect("marcador de ambiente");
            vcx.simulate_click(chip.center(), gpui_kit::Modifiers::default());
            draw(vcx);
            assert!(vcx.debug_bounds("env-card").is_some());
        });
    }

    #[gpui::test]
    fn returning_to_a_tab_keeps_the_conversation_at_the_end(cx: &mut gpui::TestAppContext) {
        with_shell("tab-scroll", cx, |shell, vcx| {
            shell.update(vcx, |shell, cx| {
                shell.store.update(cx, |s, cx| {
                    let mut other = s.threads[0].clone();
                    other.id = "t2".into();
                    s.threads.push(other);
                    for id in ["t1", "t2"] {
                        let turns = (1..=12)
                            .map(|number| crate::state::Turn {
                                number,
                                prompt: format!("pergunta {number}"),
                                items: vec![crate::state::Item::Text(
                                    "Um parágrafo de **resposta**.\n\n".repeat(200),
                                )],
                                ..Default::default()
                            })
                            .collect();
                        let chat = crate::state::Chat {
                            turns,
                            version: 1,
                            ..Default::default()
                        };
                        s.chats.insert(id.into(), chat);
                    }
                    cx.notify();
                });
            });
            let select = |id: &'static str, vcx: &mut gpui::VisualTestContext| {
                shell.update(vcx, |shell, cx| {
                    shell.store.update(cx, |s, cx| s.select_tab(id, cx));
                    cx.notify();
                });
                for _ in 0..4 {
                    draw(vcx);
                }
            };
            let distance = |vcx: &mut gpui::VisualTestContext| {
                shell.read_with(vcx, |shell, _app| {
                    let composer = &shell.composers["t1"];
                    (composer.distance_to_bottom(), composer.is_pinned())
                })
            };
            select("t1", vcx);
            select("t2", vcx);
            select("t1", vcx);
            let (left, pinned) = distance(vcx);
            assert!(pinned && left < px(1.), "faltam {left:?}, pinned={pinned}");

            // Mesmo quem saiu da aba lendo o começo volta para o fim.
            shell.update(vcx, |shell, cx| {
                shell.composers["t1"].scroll_to_top();
                cx.notify();
            });
            draw(vcx);
            assert!(!distance(vcx).1, "rolar para cima solta o acompanhamento");
            select("t2", vcx);
            select("t1", vcx);
            let (left, pinned) = distance(vcx);
            assert!(pinned && left < px(1.), "faltam {left:?}, pinned={pinned}");
        });
    }
}
