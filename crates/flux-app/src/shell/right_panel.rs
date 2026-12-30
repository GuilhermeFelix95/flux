//! Painel direito unificado: escolha inicial (`Arquivos`, `Navegador`, `Terminal`)
//! e alternância por ícones no topo, mantendo plugins à direita e rascunhos/sessões preservados.

use std::collections::BTreeMap;

use flux_protocol::{OfficialPlugin, TerminalInfo};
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
    Orch,
    Files,
    Browser,
    Terminal,
}

impl RightPanelMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Picker => "picker",
            Self::Orch => "orch",
            Self::Files => "files",
            Self::Browser => "browser",
            Self::Terminal => "terminal",
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Picker => "Painel",
            Self::Orch => "Orquestração",
            Self::Files => "Arquivos",
            Self::Browser => "Navegador",
            Self::Terminal => "Terminal",
        }
    }

    /// Aceita somente opções persistíveis válidas vindas do `ui.json`.
    pub(crate) fn parse_persisted(raw: &str) -> Option<Self> {
        match raw {
            "files" => Some(Self::Files),
            "browser" => Some(Self::Browser),
            "terminal" => Some(Self::Terminal),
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
            "O motor Chrome do plugin oficial Navegador está desativado. Ative-o em Configurações → Plugins. Arquivos e terminal continuam funcionando normalmente."
        }
        Some(p) if p.installed && !p.engines.iter().any(|e| e == "chrome") => {
            "O motor Chrome do plugin oficial Navegador não está instalado. Baixe-o em Configurações → Plugins. Arquivos e terminal continuam funcionando normalmente."
        }
        Some(_) => {
            "O plugin oficial Navegador com o motor Chrome não está instalado. Configure-o em Configurações → Plugins. Arquivos e terminal continuam funcionando normalmente."
        }
        None => {
            "O plugin oficial Navegador com o motor Chrome não está instalado ou ativo. Configure-o em Configurações → Plugins. Arquivos e terminal continuam funcionando normalmente."
        }
    };
    ("Navegador indisponível", detail)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn right_panel_header(
    mode: RightPanelMode,
    orch_dot: Option<u32>,
    has_drafts: bool,
    browser_live: bool,
    browser_open: bool,
    browser_agent_activity: bool,
    has_sidebar_pty: bool,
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
            .rounded(px(6.))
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
            "Navegador · atividade do agente (sessão compartilhada)",
            Some(theme.warn),
        )
    } else if browser_live && browser_open {
        ("Navegador · sessão compartilhada ativa", Some(theme.ok))
    } else if browser_live {
        (
            "Navegador · Chrome ativo (sessão compartilhada)",
            Some(theme.acc),
        )
    } else {
        ("Navegador · indisponível", None)
    };

    let switcher = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(theme.line))
        .bg(rgb(theme.pane))
        .child(tab_btn(
            "rp-mode-orch",
            RightPanelMode::Orch,
            "orch",
            "Orquestração",
            orch_dot,
        ))
        .child(tab_btn(
            "rp-mode-picker",
            RightPanelMode::Picker,
            "grid",
            "Escolha inicial",
            None,
        ))
        .child(tab_btn(
            "rp-mode-files",
            RightPanelMode::Files,
            "file",
            "Arquivos e editor",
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
            "Terminal",
            has_sidebar_pty.then_some(theme.acc),
        ));

    let is_browser = mode == RightPanelMode::Browser;
    let close_btn = icon_button("rev-close", theme, "x", "Fechar painel  Ctrl+B")
        .debug_selector(move || {
            if is_browser {
                "browser-close".to_owned()
            } else {
                "rev-close".to_owned()
            }
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_review(cx);
        }));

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
                .child(switcher)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.fg))
                        .child(mode.title()),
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
                        icon_button("rev-refresh", theme, "refresh", "Atualizar")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, _| s.refresh_review());
                            })),
                    )
                })
                .when(mode == RightPanelMode::Terminal, |end| {
                    end.child(
                        icon_button("rp-term-restart", theme, "refresh", "Reiniciar terminal")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.restart_sidebar_terminal(window, cx);
                            })),
                    )
                })
                .child(close_btn),
        )
        .into_any_element()
}

pub(super) struct RightPanelFocus {
    pub(super) pick_orch: FocusHandle,
    pub(super) pick_files: FocusHandle,
    pub(super) pick_browser: FocusHandle,
    pub(super) pick_terminal: FocusHandle,
    pub(super) br_settings: FocusHandle,
    pub(super) br_retry: FocusHandle,
}

impl RightPanelFocus {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            pick_orch: cx.focus_handle().tab_stop(true),
            pick_files: cx.focus_handle().tab_stop(true),
            pick_browser: cx.focus_handle().tab_stop(true),
            pick_terminal: cx.focus_handle().tab_stop(true),
            br_settings: cx.focus_handle().tab_stop(true),
            br_retry: cx.focus_handle().tab_stop(true),
        }
    }

    pub(super) fn is_picker_focused(&self, window: &Window) -> bool {
        self.pick_orch.is_focused(window)
            || self.pick_files.is_focused(window)
            || self.pick_browser.is_focused(window)
            || self.pick_terminal.is_focused(window)
    }

    pub(super) fn is_browser_unavail_focused(&self, window: &Window) -> bool {
        self.br_settings.is_focused(window) || self.br_retry.is_focused(window)
    }

    pub(super) fn cycle_picker(&self, forward: bool, window: &mut Window, cx: &mut App) {
        let handles = [
            &self.pick_files,
            &self.pick_browser,
            &self.pick_terminal,
            &self.pick_orch,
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
            .rounded(px(10.))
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
                    .rounded(px(8.))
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
        "Sessão compartilhada ativa entre projetos (Chrome)"
    } else if browser_live {
        "Prévia local ao vivo (Chrome ativo · sessão compartilhada)"
    } else {
        "Indisponível · exige plugin oficial Navegador com Chrome ativo"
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
                        .child("O que deseja abrir?"),
                )
                .child(div().text_size(px(12.)).text_color(rgb(theme.mut_)).child(
                    "A última opção fica salva por projeto. Você pode trocar pelos ícones no topo.",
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
                    "Arquivos",
                    "Árvore do projeto, rascunhos preservados e conflitos",
                    focus.pick_files.clone(),
                ))
                .child(choice(
                    "rp-pick-browser",
                    RightPanelMode::Browser,
                    "globe",
                    "Navegador",
                    browser_desc,
                    focus.pick_browser.clone(),
                ))
                .child(choice(
                    "rp-pick-terminal",
                    RightPanelMode::Terminal,
                    "term",
                    "Terminal",
                    "Shell persistente do projeto enquanto o daemon estiver ativo",
                    focus.pick_terminal.clone(),
                ))
                .child(choice(
                    "rp-pick-orch",
                    RightPanelMode::Orch,
                    "orch",
                    "Orquestração",
                    "Topologia real dos agentes delegados e progresso",
                    focus.pick_orch.clone(),
                )),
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
    let warn_bg = if theme.dark { 0xf0ad4e1a } else { 0x8f5a0614 };
    let warn_border = if theme.dark { 0xf0ad4e60 } else { 0x8f5a0650 };
    let primary_bg = if theme.dark { 0x5b9bff24 } else { 0x2563eb1c };
    let primary_border = if theme.dark { 0x5b9bff88 } else { 0x2563eb66 };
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
                .rounded(px(11.))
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
                        .rounded(px(7.))
                        .border_1()
                        .border_color(if cfg_focused {
                            rgb(theme.acc).into()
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
                        .child("Abrir Configurações"),
                )
                .child(
                    div()
                        .id("br-retry-official")
                        .debug_selector(|| "br-retry-official".to_owned())
                        .px(px(11.))
                        .py(px(5.))
                        .rounded(px(7.))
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
                        .child("Verificar novamente"),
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
            .child("Selecione um projeto para abrir o terminal.")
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
                    .rounded(px(7.))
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
                    .child("Tentar novamente"),
            )
            .into_any_element();
    }

    let Some(tid) = term_id.map(str::to_owned) else {
        let msg = if !connected {
            "Sem conexão com o daemon."
        } else if creating {
            "Abrindo terminal…"
        } else {
            "Preparando terminal…"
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

    let warn_bg = if theme.dark { 0xf0ad4e18 } else { 0x8f5a0612 };
    let bad_bg = if theme.dark { 0xf07c8418 } else { 0xb4303c12 };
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
                    .child("Sem conexão com o daemon — a sessão continua ativa se o daemon estiver rodando."),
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
                            .rounded(px(6.))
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
                            .child("Tentar novamente"),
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
                            .child(format!("Sessão encerrada (código {code}).")),
                    )
                    .child(
                        div()
                            .id("rp-term-new-after-exit")
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(6.))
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
                            .child("Novo terminal"),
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
