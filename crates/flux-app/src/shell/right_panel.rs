//! Painel direito unificado: escolha inicial (`Arquivos`, `Navegador`, `Terminal`)
//! e alternância por ícones no topo, mantendo plugins à direita e rascunhos/sessões preservados.

use std::collections::BTreeMap;

use flux_protocol::{OfficialPlugin, TerminalInfo, tr, trf};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::Shell;
use crate::{
    blocks::{settings::SettingsSection, terminal::terminal_with_resize},
    components::{icon, icon_button},
    state::Store,
    theme::Theme,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RightPanelMode {
    #[default]
    Picker,
    Files,
    Browser,
    Terminal,
    Github,
}

impl RightPanelMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Picker => "picker",
            Self::Files => "files",
            Self::Browser => "browser",
            Self::Terminal => "terminal",
            Self::Github => "github",
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Picker => tr!("Painel", "Panel"),
            Self::Files => tr!("Arquivos", "Files"),
            Self::Browser => tr!("Navegador", "Browser"),
            Self::Terminal => tr!("Terminal", "Terminal"),
            Self::Github => "GitHub",
        }
    }

    /// Aceita somente opções persistíveis válidas vindas do `ui.json`.
    pub(crate) fn parse_persisted(raw: &str) -> Option<Self> {
        match raw {
            "files" => Some(Self::Files),
            "browser" => Some(Self::Browser),
            "terminal" => Some(Self::Terminal),
            "github" => Some(Self::Github),
            _ => None,
        }
    }
}

/// Filtra `right_panel_modes` carregados do `ui.json` mantendo apenas chaves não vazias e modos válidos.
pub(crate) fn sanitize_persisted_modes(raw: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    raw.iter()
        .filter(|(k, v)| !k.trim().is_empty() && RightPanelMode::parse_persisted(v).is_some())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Resolve o modo exibido para o projeto atual sem inventar padrão silencioso na 1ª abertura.
/// Quando há `browser_temp_for` (ex.: `@flux-browser`), exibe o Navegador sem sobrescrever a preferência salva.
pub(crate) fn resolve_mode(
    saved: &BTreeMap<String, String>,
    project_id: Option<&str>,
    picker_override_for: Option<&str>,
    browser_temp_for: Option<&str>,
    fallback: RightPanelMode,
) -> RightPanelMode {
    let Some(pid) = project_id else {
        return fallback;
    };
    if picker_override_for == Some(pid) {
        return RightPanelMode::Picker;
    }
    if browser_temp_for == Some(pid) {
        return RightPanelMode::Browser;
    }
    saved
        .get(pid)
        .and_then(|s| RightPanelMode::parse_persisted(s))
        .unwrap_or(RightPanelMode::Picker)
}

/// Mensagem fiel ao estado real do plugin oficial Navegador / motor Chrome, sem supor instalação.
pub(crate) fn browser_unavailable_message(
    official: &[OfficialPlugin],
) -> (&'static str, &'static str) {
    let detail = match official.iter().find(|p| p.id == "browser") {
        Some(p)
            if p.installed && p.engines.iter().any(|e| e == "chrome") && !p.active("chrome") =>
        {
            tr!(
                "O motor Chrome do plugin oficial Navegador está desativado. Ative-o em Configurações → Plugins. Arquivos e terminal continuam funcionando normalmente.",
                "The Chrome engine of the official Browser plugin is disabled. Enable it in Settings → Plugins. Files and terminal keep working normally."
            )
        }
        Some(p) if p.installed && !p.engines.iter().any(|e| e == "chrome") => {
            tr!(
                "O motor Chrome do plugin oficial Navegador não está instalado. Baixe-o em Configurações → Plugins. Arquivos e terminal continuam funcionando normalmente.",
                "The Chrome engine of the official Browser plugin is not installed. Download it in Settings → Plugins. Files and terminal keep working normally."
            )
        }
        Some(_) => {
            tr!(
                "O plugin oficial Navegador com o motor Chrome não está instalado. Configure-o em Configurações → Plugins. Arquivos e terminal continuam funcionando normalmente.",
                "The official Browser plugin with the Chrome engine is not installed. Configure it in Settings → Plugins. Files and terminal keep working normally."
            )
        }
        None => {
            tr!(
                "O plugin oficial Navegador com o motor Chrome não está instalado ou ativo. Configure-o em Configurações → Plugins. Arquivos e terminal continuam funcionando normalmente.",
                "The official Browser plugin with the Chrome engine is not installed or active. Configure it in Settings → Plugins. Files and terminal keep working normally."
            )
        }
    };
    (tr!("Navegador indisponível", "Browser unavailable"), detail)
}

/// O que o cabeçalho mostra sobre o GitHub.
pub(super) struct GithubHeader {
    pub repo: Option<String>,
    pub running: bool,
    pub unseen: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn right_panel_header(
    mode: RightPanelMode,
    browser_only: bool,
    has_drafts: bool,
    browser_live: bool,
    browser_open: bool,
    browser_agent_activity: bool,
    has_sidebar_pty: bool,
    github: &GithubHeader,
    toggle: Stateful<Div>,
    window_controls: Option<Div>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let tab_btn = |id: &'static str,
                   target: RightPanelMode,
                   ic: &'static str,
                   tip: &'static str,
                   dot_color: Option<u32>| {
        let active = mode == target;
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(24.))
            .rounded(px(crate::theme::radius::MD))
            .cursor_pointer()
            .when(active, |b| b.bg(rgb(theme.raise)))
            .when(!active, |b| b.hover(|h| h.bg(rgb(theme.hover))))
            .active(|b| b.opacity(0.75))
            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.set_right_panel_mode(target, window, cx);
            }))
            .child(icon(ic, 14., if active { theme.acc } else { theme.mut_ }))
            .when_some(dot_color.filter(|_| !active), |b, color| {
                b.child(
                    div()
                        .absolute()
                        .top(px(3.))
                        .right(px(3.))
                        .size(px(5.))
                        .rounded_full()
                        .bg(rgb(color)),
                )
            })
    };

    let (browser_tip, browser_dot) = if browser_live && browser_agent_activity {
        (
            tr!(
                "Navegador · atividade do agente (sessão compartilhada)",
                "Browser · agent activity (shared session)"
            ),
            Some(theme.warn),
        )
    } else if browser_live && browser_open {
        (
            tr!(
                "Navegador · sessão compartilhada ativa",
                "Browser · shared session active"
            ),
            Some(theme.ok),
        )
    } else if browser_live {
        (
            tr!(
                "Navegador · Chrome ativo (sessão compartilhada)",
                "Browser · Chrome active (shared session)"
            ),
            Some(theme.acc),
        )
    } else {
        (
            tr!("Navegador · indisponível", "Browser · unavailable"),
            None,
        )
    };

    let switcher = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(crate::theme::radius::MD))
        .border_1()
        .border_color(rgb(theme.line))
        .bg(rgb(theme.pane))
        .child(tab_btn(
            "rp-mode-picker",
            RightPanelMode::Picker,
            "grid",
            tr!("Escolha inicial", "Initial choice"),
            None,
        ))
        .child(tab_btn(
            "rp-mode-files",
            RightPanelMode::Files,
            "file",
            tr!("Arquivos e editor", "Files and editor"),
            has_drafts.then_some(theme.acc),
        ))
        .child(tab_btn(
            "rp-mode-browser",
            RightPanelMode::Browser,
            "globe",
            browser_tip,
            browser_dot,
        ))
        .child(tab_btn(
            "rp-mode-terminal",
            RightPanelMode::Terminal,
            "term",
            tr!("Terminal", "Terminal"),
            has_sidebar_pty.then_some(theme.acc),
        ))
        .child(tab_btn(
            "rp-mode-github",
            RightPanelMode::Github,
            "pr",
            "GitHub",
            if github.unseen {
                Some(theme.warn)
            } else {
                github.running.then_some(theme.info)
            },
        ));

    let is_browser = mode == RightPanelMode::Browser;
    // O nome antigo do X identifica o botão que fecha, para os testes.
    let toggle = toggle.debug_selector(move || {
        if is_browser {
            "browser-close".to_owned()
        } else {
            "rev-close".to_owned()
        }
    });

    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .gap_2()
        .h(px(44.))
        .px_2()
        .cursor_grab()
        .border_b_1()
        .border_color(rgb(theme.line))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.start_review_drag(event, cx);
            }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .children((!browser_only).then_some(switcher))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.fg))
                        .child(match (&github.repo, mode) {
                            (Some(repo), RightPanelMode::Github) => {
                                SharedString::from(repo.clone())
                            }
                            _ => mode.title().into(),
                        }),
                )
                // Ponto verde: a aba está acompanhando o repositório.
                .when(
                    mode == RightPanelMode::Github && github.repo.is_some(),
                    |row| row.child(crate::components::dot(theme.ok)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.))
                .when(mode == RightPanelMode::Files, |end| {
                    end.child(
                        icon_button("rev-refresh", theme, "refresh", tr!("Atualizar", "Refresh"))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, _| s.refresh_review());
                            })),
                    )
                })
                .when(mode == RightPanelMode::Terminal, |end| {
                    end.child(
                        icon_button(
                            "rp-term-restart",
                            theme,
                            "refresh",
                            tr!("Reiniciar terminal", "Restart terminal"),
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.restart_sidebar_terminal(window, cx);
                        })),
                    )
                })
                .when(mode == RightPanelMode::Github, |end| {
                    end.child(
                        icon_button("gh-refresh", theme, "refresh", tr!("Atualizar", "Refresh"))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, _| s.refresh_github());
                            })),
                    )
                })
                .child(toggle)
                .children(window_controls),
        )
        .into_any_element()
}

pub(super) struct RightPanelFocus {
    pub(super) pick_files: FocusHandle,
    pub(super) pick_browser: FocusHandle,
    pub(super) pick_terminal: FocusHandle,
    pub(super) pick_github: FocusHandle,
    pub(super) br_settings: FocusHandle,
    pub(super) br_retry: FocusHandle,
}

impl RightPanelFocus {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            pick_files: cx.focus_handle().tab_stop(true),
            pick_browser: cx.focus_handle().tab_stop(true),
            pick_terminal: cx.focus_handle().tab_stop(true),
            pick_github: cx.focus_handle().tab_stop(true),
            br_settings: cx.focus_handle().tab_stop(true),
            br_retry: cx.focus_handle().tab_stop(true),
        }
    }

    pub(super) fn is_picker_focused(&self, window: &Window) -> bool {
        self.pick_files.is_focused(window)
            || self.pick_browser.is_focused(window)
            || self.pick_terminal.is_focused(window)
            || self.pick_github.is_focused(window)
    }

    pub(super) fn is_browser_unavail_focused(&self, window: &Window) -> bool {
        self.br_settings.is_focused(window) || self.br_retry.is_focused(window)
    }

    pub(super) fn cycle_picker(&self, forward: bool, window: &mut Window, cx: &mut App) {
        let handles = [
            &self.pick_files,
            &self.pick_browser,
            &self.pick_terminal,
            &self.pick_github,
        ];
        let cur = handles
            .iter()
            .position(|fh| fh.is_focused(window))
            .unwrap_or(0);
        let next = if forward {
            (cur + 1) % handles.len()
        } else {
            (cur + handles.len() - 1) % handles.len()
        };
        window.focus(handles[next], cx);
    }

    pub(super) fn cycle_browser_unavail(&self, window: &mut Window, cx: &mut App) {
        if self.br_settings.is_focused(window) {
            window.focus(&self.br_retry, cx);
        } else {
            window.focus(&self.br_settings, cx);
        }
    }
}

pub(super) fn right_panel_picker_view(
    browser_live: bool,
    browser_open: bool,
    focus: &RightPanelFocus,
    window: &Window,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let choice = |id: &'static str,
                  target: RightPanelMode,
                  ic: &'static str,
                  title: &'static str,
                  desc: &'static str,
                  fh: FocusHandle| {
        let is_focused = fh.is_focused(window);
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .flex()
            .items_center()
            .gap(px(11.))
            .w_full()
            .px(px(12.))
            .py(px(10.))
            .rounded(px(crate::theme::radius::LG))
            .border_1()
            .border_color(rgb(if is_focused { theme.acc } else { theme.line }))
            .bg(rgb(theme.pane))
            .cursor_pointer()
            .track_focus(&fh)
            .hover(|b| b.border_color(rgb(theme.focus)).bg(rgb(theme.hover)))
            .active(|b| b.opacity(0.8))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.set_right_panel_mode(target, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.set_right_panel_mode(target, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(32.))
                    .rounded(px(crate::theme::radius::MD))
                    .bg(rgb(theme.raise))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(icon(ic, 16., theme.acc)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.fg))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.mut_))
                            .child(desc),
                    ),
            )
    };

    let browser_desc = if browser_live && browser_open {
        tr!(
            "Sessão compartilhada ativa entre projetos (Chrome)",
            "Shared session active across projects (Chrome)"
        )
    } else if browser_live {
        tr!(
            "Prévia local ao vivo (Chrome ativo · sessão compartilhada)",
            "Live local preview (Chrome active · shared session)"
        )
    } else {
        tr!(
            "Indisponível · exige plugin oficial Navegador com Chrome ativo",
            "Unavailable · requires official Browser plugin with Chrome active"
        )
    };

    div()
        .id("rp-picker")
        .debug_selector(|| "rp-picker".to_owned())
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .p(px(16.))
        .gap(px(12.))
        .overflow_y_scroll()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.fg))
                        .child(tr!("O que deseja abrir?", "What do you want to open?")),
                )
                .child(div().text_size(px(12.)).text_color(rgb(theme.mut_)).child(
                    tr!(
                        "A última opção fica salva por projeto. Você pode trocar pelos ícones no topo.",
                        "The last option is saved per project. You can switch using the icons at the top."
                    ),
                )),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(choice(
                    "rp-pick-files",
                    RightPanelMode::Files,
                    "file",
                    tr!("Arquivos", "Files"),
                    tr!(
                        "Árvore do projeto, rascunhos preservados e conflitos",
                        "Project tree, preserved drafts and conflicts"
                    ),
                    focus.pick_files.clone(),
                ))
                .child(choice(
                    "rp-pick-browser",
                    RightPanelMode::Browser,
                    "globe",
                    tr!("Navegador", "Browser"),
                    browser_desc,
                    focus.pick_browser.clone(),
                ))
                .child(choice(
                    "rp-pick-terminal",
                    RightPanelMode::Terminal,
                    "term",
                    tr!("Terminal", "Terminal"),
                    tr!(
                        "Shell persistente do projeto enquanto o daemon estiver ativo",
                        "Persistent project shell while the daemon is running"
                    ),
                    focus.pick_terminal.clone(),
                ))
                .child(choice(
                    "rp-pick-github",
                    RightPanelMode::Github,
                    "pr",
                    "GitHub",
                    tr!(
                        "Pull requests, issues e Actions do projeto",
                        "Project pull requests, issues and Actions"
                    ),
                    focus.pick_github.clone(),
                ))
        )
        .into_any_element()
}

pub(super) fn browser_unavailable_view(
    official: &[OfficialPlugin],
    focus: &RightPanelFocus,
    window: &Window,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let (title, detail) = browser_unavailable_message(official);
    let warn_bg = theme.tint(theme.warn);
    let warn_border = (theme.warn << 8) | 0x60;
    let primary_bg = theme.tint(theme.fg);
    let primary_border = (theme.fg << 8) | 0x55;
    let cfg_focused = focus.br_settings.is_focused(window);
    let retry_focused = focus.br_retry.is_focused(window);

    div()
        .id("browser-unavailable")
        .debug_selector(|| "browser-panel".to_owned())
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .items_center()
        .justify_center()
        .p(px(24.))
        .gap(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(42.))
                .rounded(px(crate::theme::radius::LG))
                .bg(rgba(warn_bg))
                .border_1()
                .border_color(rgba(warn_border))
                .child(icon("shield", 19., theme.warn)),
        )
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.fg))
                .text_center()
                .child(title),
        )
        .child(
            div()
                .max_w(px(300.))
                .text_size(px(12.))
                .text_color(rgb(theme.mut_))
                .text_center()
                .child(detail),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .pt(px(2.))
                .child(
                    div()
                        .id("br-open-settings")
                        .debug_selector(|| "br-open-settings".to_owned())
                        .px(px(11.))
                        .py(px(5.))
                        .rounded(px(crate::theme::radius::MD))
                        .border_1()
                        .border_color(if cfg_focused {
                            rgb(theme.acc)
                        } else {
                            rgba(primary_border)
                        })
                        .bg(rgba(primary_bg))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.acc))
                        .cursor_pointer()
                        .track_focus(&focus.br_settings)
                        .hover(|b| b.opacity(0.9))
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                this.settings_section = SettingsSection::Plugins;
                                this.open_settings(cx);
                                cx.stop_propagation();
                            }
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_section = SettingsSection::Plugins;
                            this.open_settings(cx);
                        }))
                        .child(tr!("Abrir Configurações", "Open Settings")),
                )
                .child(
                    div()
                        .id("br-retry-official")
                        .debug_selector(|| "br-retry-official".to_owned())
                        .px(px(11.))
                        .py(px(5.))
                        .rounded(px(crate::theme::radius::MD))
                        .border_1()
                        .border_color(rgb(if retry_focused { theme.acc } else { theme.line }))
                        .bg(rgb(theme.raise))
                        .text_size(px(12.))
                        .text_color(rgb(theme.fg))
                        .cursor_pointer()
                        .track_focus(&focus.br_retry)
                        .hover(|b| b.bg(rgb(theme.hover)))
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                this.store.update(cx, |s, _| s.refresh_official());
                                cx.stop_propagation();
                            }
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, _| s.refresh_official());
                        }))
                        .child(tr!("Verificar novamente", "Check again")),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn sidebar_terminal_view(
    ws_id: Option<&str>,
    connected: bool,
    term_info: Option<&TerminalInfo>,
    term_id: Option<&str>,
    creating: bool,
    error: Option<&str>,
    allow_resize: bool,
    modal_open: bool,
    focus: &FocusHandle,
    focused: bool,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let Some(ws) = ws_id.map(str::to_owned) else {
        return div()
            .id("rp-terminal-empty")
            .debug_selector(|| "rp-terminal-empty".to_owned())
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_4()
            .track_focus(focus)
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .child(tr!(
                "Selecione um projeto para abrir o terminal.",
                "Select a project to open the terminal."
            ))
            .into_any_element();
    };

    if let Some(err) = error
        && term_id.is_none()
    {
        let retry_ws = ws;
        return div()
            .id("rp-terminal-error")
            .debug_selector(|| "rp-terminal-error".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .track_focus(focus)
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme.bad))
                    .text_center()
                    .child(err.to_owned()),
            )
            .child(
                div()
                    .id("rp-term-retry")
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(crate::theme::radius::MD))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .bg(rgb(theme.raise))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .hover(|b| b.bg(rgb(theme.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store
                            .update(cx, |s, _| s.retry_sidebar_terminal(&retry_ws));
                        cx.notify();
                    }))
                    .child(tr!("Tentar novamente", "Try again")),
            )
            .into_any_element();
    }

    let Some(tid) = term_id.map(str::to_owned) else {
        let msg = if !connected {
            tr!("Sem conexão com o daemon.", "Not connected to the daemon.")
        } else if creating {
            tr!("Abrindo terminal…", "Opening terminal…")
        } else {
            tr!("Preparando terminal…", "Preparing terminal…")
        };
        return div()
            .id("rp-terminal-loading")
            .debug_selector(|| "rp-terminal-loading".to_owned())
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_4()
            .track_focus(focus)
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .child(msg)
            .into_any_element();
    };

    let warn_bg = theme.tint(theme.warn);
    let bad_bg = theme.tint(theme.bad);
    let exit_code = term_info.and_then(|t| t.exit_code);
    let scroll_id = tid.clone();
    let click_focus = focus.clone();
    let retry_ws = ws;

    div()
        .id("rp-terminal-panel")
        .debug_selector(|| "rp-terminal-panel".to_owned())
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .bg(rgb(theme.pane))
        .when(!connected, |el| {
            el.child(
                div()
                    .flex_none()
                    .px(px(10.))
                    .py(px(6.))
                    .bg(rgba(warn_bg))
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .text_size(px(11.5))
                    .text_color(rgb(theme.warn))
                    .child(tr!(
                        "Sem conexão com o daemon — a sessão continua ativa se o daemon estiver rodando.",
                        "Not connected to the daemon — the session stays active if the daemon is running."
                    )),
            )
        })
        .when_some(error, |el, err| {
            let ws_r = retry_ws.clone();
            el.child(
                div()
                    .debug_selector(|| "rp-terminal-attach-error".to_owned())
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px(px(10.))
                    .py(px(6.))
                    .bg(rgba(bad_bg))
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.bad))
                            .child(err.to_owned()),
                    )
                    .child(
                        div()
                            .id("rp-term-retry-inline")
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(px(crate::theme::radius::MD))
                            .border_1()
                            .border_color(rgb(theme.line))
                            .bg(rgb(theme.raise))
                            .text_size(px(11.))
                            .text_color(rgb(theme.fg))
                            .cursor_pointer()
                            .hover(|b| b.bg(rgb(theme.hover)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.store
                                    .update(cx, |s, _| s.retry_sidebar_terminal(&ws_r));
                                cx.notify();
                            }))
                            .child(tr!("Tentar novamente", "Try again")),
                    ),
            )
        })
        .child(
            div()
                .id("rp-terminal-canvas")
                .flex_1()
                .min_w_0()
                .min_h_0()
                .p_2()
                .overflow_hidden()
                .when(!modal_open, |canvas| {
                    canvas.key_context(crate::shell::TERMINAL_CONTEXT)
                })
                .track_focus(focus)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_, _, window, cx| {
                        window.focus(&click_focus, cx);
                    }),
                )
                .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                    this.on_scroll(&scroll_id, event, cx);
                    cx.stop_propagation();
                }))
                .child(terminal_with_resize(
                    store.clone(),
                    tid,
                    theme,
                    focused,
                    allow_resize,
                )),
        )
        .when_some(exit_code, |el, code| {
            el.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px(px(10.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(rgb(theme.line))
                    .bg(rgb(theme.hover))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.mut_))
                            .child(trf!(
                                "Sessão encerrada (código {code}).",
                                "Session ended (code {code})."
                            )),
                    )
                    .child(
                        div()
                            .id("rp-term-new-after-exit")
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(crate::theme::radius::MD))
                            .border_1()
                            .border_color(rgb(theme.line))
                            .bg(rgb(theme.raise))
                            .text_size(px(11.5))
                            .text_color(rgb(theme.fg))
                            .cursor_pointer()
                            .hover(|b| b.bg(rgb(theme.hover)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.restart_sidebar_terminal(window, cx);
                            }))
                            .child(tr!("Novo terminal", "New terminal")),
                    ),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn resolves_picker_on_first_open_and_persists_valid_modes_per_project() {
        let mut saved = BTreeMap::new();
        assert_eq!(
            resolve_mode(&saved, Some("proj-a"), None, None, RightPanelMode::Picker),
            RightPanelMode::Picker
        );

        saved.insert("proj-a".into(), "terminal".into());
        saved.insert("proj-b".into(), "browser".into());
        assert_eq!(
            resolve_mode(&saved, Some("proj-a"), None, None, RightPanelMode::Picker),
            RightPanelMode::Terminal
        );
        assert_eq!(
            resolve_mode(&saved, Some("proj-b"), None, None, RightPanelMode::Picker),
            RightPanelMode::Browser
        );
        assert_eq!(
            resolve_mode(&saved, Some("proj-c"), None, None, RightPanelMode::Picker),
            RightPanelMode::Picker
        );
        // Override de escolha inicial afeta só o projeto pedido, sem apagar o salvo.
        assert_eq!(
            resolve_mode(
                &saved,
                Some("proj-a"),
                Some("proj-a"),
                None,
                RightPanelMode::Picker
            ),
            RightPanelMode::Picker
        );
        assert_eq!(
            resolve_mode(
                &saved,
                Some("proj-b"),
                Some("proj-a"),
                None,
                RightPanelMode::Picker
            ),
            RightPanelMode::Browser
        );
        // Navegador temporário sobrepõe a visualização sem apagar a preferência salva.
        assert_eq!(
            resolve_mode(
                &saved,
                Some("proj-a"),
                None,
                Some("proj-a"),
                RightPanelMode::Picker
            ),
            RightPanelMode::Browser
        );
        assert_eq!(
            resolve_mode(
                &saved,
                Some("proj-b"),
                None,
                Some("proj-a"),
                RightPanelMode::Picker
            ),
            RightPanelMode::Browser
        );
        assert_eq!(
            resolve_mode(&saved, None, None, None, RightPanelMode::Files),
            RightPanelMode::Files
        );
    }

    #[core::prelude::v1::test]
    fn sanitizes_invalid_persisted_modes_and_empty_keys() {
        let mut raw = BTreeMap::new();
        raw.insert("proj-a".into(), "files".into());
        raw.insert("proj-b".into(), "orch".into());
        raw.insert("proj-c".into(), "picker".into());
        raw.insert("  ".into(), "terminal".into());
        let clean = sanitize_persisted_modes(&raw);
        assert_eq!(clean.len(), 1);
        assert_eq!(clean.get("proj-a").map(String::as_str), Some("files"));
    }

    #[core::prelude::v1::test]
    fn browser_unavailable_message_reflects_actual_chrome_state() {
        let (_, missing) = browser_unavailable_message(&[]);
        assert!(missing.contains("não está instalado"));

        let no_chrome = OfficialPlugin {
            id: "browser".into(),
            installed: true,
            engines: vec!["obscura".into()],
            enabled_engines: vec!["obscura".into()],
            ..OfficialPlugin::default()
        };
        let (_, msg) = browser_unavailable_message(&[no_chrome]);
        assert!(msg.contains("não está instalado"));
        assert!(msg.contains("Configurações"));

        let disabled = OfficialPlugin {
            id: "browser".into(),
            installed: true,
            engines: vec!["chrome".into()],
            enabled_engines: vec![],
            ..OfficialPlugin::default()
        };
        let (_, msg) = browser_unavailable_message(&[disabled]);
        assert!(msg.contains("desativado"));
        assert!(msg.contains("Configurações"));
    }
}
