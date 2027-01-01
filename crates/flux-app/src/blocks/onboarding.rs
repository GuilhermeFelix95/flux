//! Primeiro acesso em três passos e a lista de agentes, que Configurações também usa.

use std::path::PathBuf;

use flux_protocol::{AgentTool, tr, trf};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::{
        chat::{provider_icon, provider_label},
        settings::login_panel,
    },
    components::{ButtonKind, button, dot, icon},
    shell::{Shell, ThemePref},
    state::Store,
    theme::{Theme, radius},
};

/// Passo em que o primeiro acesso está e a pasta escolhida.
#[derive(Default)]
pub struct Onboarding {
    pub step: u8,
    pub folder: Option<Folder>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Folder {
    Existing(PathBuf),
    New(PathBuf),
}

/// Pronto para conversar: instalado e sem a CLI dizer que falta login.
pub fn ready(agent: &AgentTool) -> bool {
    agent.installed && agent.logged_in != Some(false)
}

fn about(id: &str) -> &'static str {
    match id {
        "claude" => tr!(
            "Da Anthropic. Usa sua conta Claude.",
            "By Anthropic. Uses your Claude account."
        ),
        "codex" => tr!(
            "Da OpenAI. Usa sua conta ChatGPT.",
            "By OpenAI. Uses your ChatGPT account."
        ),
        "antigravity" => tr!(
            "Do Google. Usa sua conta Google.",
            "By Google. Uses your Google account."
        ),
        "grok" => tr!(
            "Da xAI. Usa sua conta Grok ou Cursor.",
            "By xAI. Uses your Grok or Cursor account."
        ),
        _ => tr!(
            "Código aberto. Funciona com vários provedores.",
            "Open source. Works with many providers."
        ),
    }
}

fn agent_row(agent: &AgentTool, store: &Entity<Store>, theme: Theme) -> AnyElement {
    let id = agent.id.clone();
    let (color, status): (u32, String) = if agent.busy {
        let text = agent.percent.map_or_else(
            || tr!("Instalando…", "Installing…").to_owned(),
            |p| trf!("Baixando… {p}%", "Downloading… {p}%"),
        );
        (theme.acc, text)
    } else if let Some(error) = &agent.error {
        (theme.bad, error.clone())
    } else if !agent.installed {
        (theme.line, tr!("Não instalado", "Not installed").into())
    } else if agent.logged_in == Some(false) {
        (
            theme.warn,
            tr!(
                "Instalado. Falta entrar na conta",
                "Installed. Sign-in needed"
            )
            .into(),
        )
    } else if let Some(version) = &agent.update {
        (
            theme.warn,
            trf!(
                "Atualização disponível: {version}",
                "Update available: {version}"
            ),
        )
    } else if agent.logged_in == Some(true) {
        (theme.ok, tr!("Pronto para usar", "Ready to use").into())
    } else {
        (theme.ok, tr!("Instalado", "Installed").into())
    };

    // Uma ação principal por linha; entrar continua à mão quando a CLI não informa o login.
    let act = |key: &str,
               kind: ButtonKind,
               label: &'static str,
               run: fn(&mut Store, &str, &mut Context<Store>)| {
        let (store, id, selector) = (store.clone(), id.clone(), format!("agent-{key}-{id}"));
        button(SharedString::from(selector.clone()), theme, kind, label)
            .debug_selector(move || selector.clone())
            .on_click(move |_, _, cx| store.update(cx, |s, cx| run(s, &id, cx)))
    };
    let mut actions = Vec::new();
    if agent.busy {
        actions.push(act(
            "cancel",
            ButtonKind::Secondary,
            tr!("Cancelar", "Cancel"),
            |s, id, _| s.cancel_agent(id),
        ));
    } else if !agent.installed {
        let label = if agent.error.is_some() {
            tr!("Tentar de novo", "Try again")
        } else {
            tr!("Instalar", "Install")
        };
        actions.push(act("install", ButtonKind::Secondary, label, |s, id, _| {
            s.install_agent(id)
        }));
    } else {
        if agent.update.is_some() {
            actions.push(act(
                "update",
                ButtonKind::Secondary,
                tr!("Atualizar", "Update"),
                |s, id, _| s.update_agent(id),
            ));
        }
        if agent.logged_in != Some(true) {
            actions.push(act(
                "login",
                ButtonKind::Secondary,
                tr!("Entrar", "Sign in"),
                |s, id, cx| s.login_agent(id, cx),
            ));
        }
    }

    div()
        .flex()
        .items_center()
        .gap_3()
        .px_3()
        .py(px(9.))
        .child(
            div()
                .flex_none()
                .size(px(28.))
                .rounded(px(radius::MD))
                .bg(rgb(theme.raise))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(provider_icon(&agent.id), 15., theme.fg)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(provider_label(&agent.id)),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.mut_))
                        .child(about(&agent.id)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(11.5))
                        .child(dot(color))
                        .child(div().min_w_0().child(status)),
                )
                .when_some(agent.percent.filter(|_| agent.busy), |d, percent| {
                    d.child(
                        div()
                            .mt(px(4.))
                            .h(px(3.))
                            .w_full()
                            .bg(rgb(theme.line))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(f32::from(percent.min(100)) / 100.))
                                    .bg(rgb(theme.acc)),
                            ),
                    )
                }),
        )
        .children(actions)
        .into_any_element()
}

pub fn agent_list(agents: &[AgentTool], store: &Entity<Store>, theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(radius::LG))
        .border_1()
        .border_color(rgb(theme.line))
        .children(agents.iter().enumerate().map(|(i, agent)| {
            div()
                .when(i > 0, |d| d.border_t_1().border_color(rgb(theme.line)))
                .child(agent_row(agent, store, theme))
        }))
}

/// Escolha entre poucas opções, lado a lado.
fn choice(
    id: &'static str,
    label: &'static str,
    selected: bool,
    theme: Theme,
    cx: &mut Context<Shell>,
    pick: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .px_3()
        .py(px(3.))
        .rounded(px(radius::MD))
        .cursor_pointer()
        .text_color(rgb(if selected { theme.fg } else { theme.mut_ }))
        .when(selected, |d| d.bg(rgb(theme.raise)))
        .on_click(cx.listener(move |this, _, window, cx| pick(this, window, cx)))
        .child(label)
}

fn heading(title: &'static str, text: &'static str, theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(22.))
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        )
        .child(div().text_color(rgb(theme.mut_)).child(text))
}

fn welcome(
    language: Option<&str>,
    theme_pref: ThemePref,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let row = |label: &'static str| {
        div()
            .flex()
            .items_center()
            .justify_between()
            .py_3()
            .border_t_1()
            .border_color(rgb(theme.line))
            .child(label)
    };
    let english = match language {
        Some(code) => code == "en",
        None => tr!("pt", "en") == "en",
    };
    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(img("brand/flux-icon.png").size(px(44.)))
        .child(heading(
            tr!("Bem-vindo ao Flux", "Welcome to Flux"),
            tr!(
                "Peça em português o que quer construir. Um agente de IA faz no seu computador e você acompanha cada passo.",
                "Describe what you want to build. An AI agent does it on your computer and you follow every step."
            ),
            theme,
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .child(
                    row(tr!("Idioma", "Language")).child(
                        div()
                            .flex()
                            .gap_1()
                            .child(choice("onb-pt", "Português", !english, theme, cx, |s, _, cx| {
                                s.set_language(Some("pt-BR"), cx)
                            }))
                            .child(choice("onb-en", "English", english, theme, cx, |s, _, cx| {
                                s.set_language(Some("en"), cx)
                            })),
                    ),
                )
                .child(
                    row(tr!("Tema", "Theme")).child(
                        div()
                            .flex()
                            .gap_1()
                            .child(choice(
                                "onb-dark",
                                tr!("Escuro", "Dark"),
                                theme_pref == ThemePref::Dark,
                                theme,
                                cx,
                                |s, w, cx| s.set_theme_pref(ThemePref::Dark, w, cx),
                            ))
                            .child(choice(
                                "onb-light",
                                tr!("Claro", "Light"),
                                theme_pref == ThemePref::Light,
                                theme,
                                cx,
                                |s, w, cx| s.set_theme_pref(ThemePref::Light, w, cx),
                            )),
                    ),
                ),
        )
}

fn folder_card(
    id: &'static str,
    title: &'static str,
    detail: String,
    selected: bool,
    theme: Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex()
        .flex_col()
        .gap(px(2.))
        .px_4()
        .py_3()
        .rounded(px(radius::LG))
        .border_1()
        .border_color(rgb(if selected { theme.fg } else { theme.line }))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(theme.hover)))
        .child(title)
        .child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .child(detail),
        )
}

fn folders(folder: Option<&Folder>, theme: Theme, cx: &mut Context<Shell>) -> Div {
    let existing = match folder {
        Some(Folder::Existing(path)) => Some(path.display().to_string()),
        _ => None,
    };
    let new = match folder {
        Some(Folder::New(path)) => Some(path.display().to_string()),
        _ => None,
    };
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(heading(
            tr!("Onde vamos trabalhar?", "Where shall we work?"),
            tr!(
                "O agente trabalha na pasta que você escolher.",
                "The agent works in the folder you choose."
            ),
            theme,
        ))
        .child(
            folder_card(
                "onb-open",
                tr!(
                    "Abrir uma pasta que já tenho",
                    "Open a folder I already have"
                ),
                existing.clone().unwrap_or_else(|| {
                    tr!(
                        "Um projeto que já está no computador",
                        "A project already on this computer"
                    )
                    .into()
                }),
                existing.is_some(),
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| this.onboarding_pick_folder(cx))),
        )
        .child(
            folder_card(
                "onb-new",
                tr!("Começar um projeto novo", "Start a new project"),
                new.clone().unwrap_or_else(|| {
                    tr!(
                        "O Flux cria a pasta para você",
                        "Flux creates the folder for you"
                    )
                    .into()
                }),
                new.is_some(),
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| this.onboarding_new_folder(cx))),
        )
}

#[allow(clippy::too_many_arguments)]
pub fn onboarding_view(
    onboarding: &Onboarding,
    agents: &[AgentTool],
    login_terminal: Option<&str>,
    language: Option<&str>,
    theme_pref: ThemePref,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let step = onboarding.step;
    let count = agents.iter().filter(|a| ready(a)).count();
    let body = match step {
        0 => welcome(language, theme_pref, theme, cx),
        1 => {
            let login = login_terminal.map(|id| login_panel(id, store, theme, cx));
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(heading(
                    tr!("Escolha seus agentes", "Choose your agents"),
                    tr!(
                        "Um já basta para começar. O Flux instala para você, sem terminal.",
                        "One is enough to start. Flux installs it for you."
                    ),
                    theme,
                ))
                .child(agent_list(agents, store, theme))
                .children(login)
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.mut_))
                        .child(trf!(
                            "Prontos para usar: {count}. Você pode mudar isso depois em Configurações.",
                            "Ready to use: {count}. You can change this later in Settings."
                        )),
                )
        }
        _ => folders(onboarding.folder.as_ref(), theme, cx),
    };
    let (label, kind) = match step {
        0 => (tr!("Começar", "Get started"), ButtonKind::Primary),
        1 if count == 0 => (
            tr!("Pular por agora", "Skip for now"),
            ButtonKind::Secondary,
        ),
        1 => (tr!("Continuar", "Continue"), ButtonKind::Primary),
        _ => (tr!("Entrar no Flux", "Enter Flux"), ButtonKind::Primary),
    };
    let blocked = step >= 2 && onboarding.folder.is_none();
    let footer = div()
        .flex()
        .items_center()
        .gap_3()
        .child(div().flex_1().flex().gap(px(6.)).children((0..3).map(|i| {
            div()
                .w(px(18.))
                .h(px(3.))
                .bg(rgb(if i <= step { theme.fg } else { theme.line }))
        })))
        .when(step > 0, |d| {
            d.child(
                button(
                    "onb-back",
                    theme,
                    ButtonKind::Secondary,
                    tr!("Voltar", "Back"),
                )
                .on_click(cx.listener(|this, _, _, cx| this.onboarding_back(cx))),
            )
        })
        .child(
            button("onb-next", theme, kind, label)
                .debug_selector(|| "onb-next".into())
                .when(blocked, |b| b.opacity(0.4))
                .on_click(cx.listener(|this, _, _, cx| this.onboarding_next(cx))),
        );

    div()
        .id("onboarding")
        .debug_selector(|| "onboarding".into())
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .p_6()
        .gap_4()
        .bg(rgb(theme.pane))
        .child(
            div()
                .id("onboarding-body")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_center()
                .child(div().my_auto().w_full().max_w(px(520.)).child(body)),
        )
        .child(div().w_full().max_w(px(520.)).child(footer))
        .into_any_element()
}
