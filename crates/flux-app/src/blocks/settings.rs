//! Página de configurações dividida por seções (Aparência e Provedores).

use std::collections::BTreeMap;

use flux_protocol::{
    OfficialPlugin, OrchestratorSpec, PluginInfo, PluginState, PluginTheme, Provider, SlotKind, tr,
    trf,
};
use gpui_kit::component::{
    Disableable,
    input::{Input, InputState},
    scroll::{Scrollbar, ScrollbarMode},
    switch::Switch,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::{
        chat::{flux_account, provider_display, provider_icon, provider_icon_for, provider_label},
        official::{browser_data_card, official_card},
        onboarding::agent_list,
        terminal::terminal,
        updates::updates_section,
    },
    components::{icon, icon_button},
    keys, motion,
    shell::{Shell, ThemePref},
    state::Store,
    theme::{
        FONT_OPTIONS, FONT_SIZE_DEFAULT, FONT_SIZE_MAX, FONT_SIZE_MIN, FONT_SIZE_STEP, Theme,
        UI_FONT, resolved_font_family,
    },
    update::Updater,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    General,
    Appearance,
    Voice,
    Providers,
    Orchestration,
    Flux,
    Plugins,
    Browser,
    Computer,
    Updates,
}

#[allow(clippy::too_many_arguments)]
pub fn settings_view(
    flux_form: &FluxForm,
    providers: &[Provider],
    orchestrators: &[OrchestratorSpec],
    confirm_delete_orch: Option<&str>,
    plugins: &[PluginInfo],
    official: &[OfficialPlugin],
    confirm_delete_plugin: Option<&str>,
    section: SettingsSection,
    section_anim: u64,
    voice_section: Option<AnyElement>,
    language: Option<&str>,
    theme_pref: ThemePref,
    plugin_theme: Option<&str>,
    font_family: &str,
    font_size: f32,
    reduced_motion: bool,
    reduced_motion_focus: &FocusHandle,
    notifications: (bool, bool),
    active_slots: &BTreeMap<String, String>,
    account_base: &str,
    account_input: &Entity<InputState>,
    github_input: &Entity<InputState>,
    github_form_open: bool,
    login_terminal: Option<&str>,
    settings_anim: u64,
    store: &Entity<Store>,
    updater: &Entity<Updater>,
    window: &Window,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let browser_on = official
        .iter()
        .any(|plugin| plugin.id == "browser" && plugin.active("chrome"));
    let groups = [
        (
            tr!("Geral", "General"),
            vec![
                (
                    SettingsSection::General,
                    "Geral",
                    tr!("Geral", "General"),
                    "settings",
                ),
                (
                    SettingsSection::Appearance,
                    "Aparência",
                    tr!("Aparência", "Appearance"),
                    "sun",
                ),
                (SettingsSection::Voice, "Voz", tr!("Voz", "Voice"), "mic"),
            ],
        ),
        (
            tr!("Agentes", "Agents"),
            vec![
                (
                    SettingsSection::Providers,
                    "Provedores",
                    tr!("Provedores", "Providers"),
                    "agent",
                ),
                (
                    SettingsSection::Orchestration,
                    "Orquestração",
                    tr!("Orquestração", "Orchestration"),
                    "split",
                ),
                (
                    SettingsSection::Flux,
                    "Flux experimental",
                    "Flux experimental",
                    "agent",
                ),
            ],
        ),
        (
            tr!("Sistema", "System"),
            [
                Some((SettingsSection::Plugins, "Plugins", "Plugins", "grip")),
                browser_on.then(|| {
                    (
                        SettingsSection::Browser,
                        "Navegador",
                        tr!("Navegador", "Browser"),
                        "globe",
                    )
                }),
                Some((
                    SettingsSection::Computer,
                    "Computer use",
                    "Computer use",
                    "shield",
                )),
                Some((
                    SettingsSection::Updates,
                    "Atualizações",
                    tr!("Atualizações", "Updates"),
                    "refresh",
                )),
            ]
            .into_iter()
            .flatten()
            .collect(),
        ),
    ];
    let has_update = updater.read(cx).available().is_some();
    let plugin_update = store.read(cx).plugin_update_pending();
    let mut nav: Vec<AnyElement> = Vec::new();
    for (group, items) in groups {
        nav.push(
            group_label(group, theme)
                .px(px(10.))
                .pt(px(10.))
                .pb(px(2.))
                .into_any_element(),
        );
        for (target, id_label, label, ico) in items {
            let active = section == target;
            let selector = format!("settings-nav-{id_label}");
            nav.push(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(crate::theme::radius::MD))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .bg(rgb(if active { theme.raise } else { theme.pane }))
                    .text_color(rgb(if active { theme.fg } else { theme.mut_ }))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .hover(|b| b.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
                    .active(|b| b.opacity(0.75))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_settings_section(target, cx);
                    }))
                    .child(icon(ico, 14., if active { theme.fg } else { theme.mut_ }))
                    .child(label)
                    .when(
                        (target == SettingsSection::Updates && has_update)
                            || (target == SettingsSection::Plugins && plugin_update),
                        |item| item.child(div().size(px(6.)).rounded_full().bg(rgb(theme.fg))),
                    )
                    .into_any_element(),
            );
        }
    }

    let content: AnyElement = match section {
        SettingsSection::General => div()
            .flex()
            .flex_col()
            .gap_5()
            .child(language_picker(language, theme, cx))
            .child(notifications_section(notifications, theme, cx))
            .child(block(
                tr!("Movimento", "Motion"),
                theme,
                grouped(
                    vec![
                        motion_block(reduced_motion, reduced_motion_focus, window, theme, cx)
                            .into_any_element(),
                    ],
                    theme,
                ),
            ))
            .into_any_element(),
        SettingsSection::Appearance => appearance_section(
            theme_pref,
            plugin_theme,
            font_family,
            font_size,
            active_slots,
            plugins,
            theme,
            cx,
        )
        .into_any_element(),
        SettingsSection::Voice => voice_section.unwrap_or_else(|| div().into_any_element()),
        SettingsSection::Providers => providers_section(
            providers,
            account_base,
            account_input,
            login_terminal,
            store,
            theme,
            cx,
        )
        .into_any_element(),
        SettingsSection::Orchestration => div()
            .flex()
            .flex_col()
            .gap_5()
            .child(reserve_block(providers, store, theme, cx))
            .child(orchestrators_section(
                orchestrators,
                confirm_delete_orch,
                store,
                theme,
                cx,
            ))
            .into_any_element(),
        // O plugin pode ser desligado com a página aberta.
        SettingsSection::Browser => browser_on
            .then(|| browser_data_card(store, theme, cx))
            .into_iter()
            .fold(div(), ParentElement::child)
            .into_any_element(),
        SettingsSection::Computer => computer_section(store, theme, cx).into_any_element(),
        SettingsSection::Flux => {
            flux_section(flux_form, login_terminal, store, theme, cx).into_any_element()
        }
        SettingsSection::Updates => updates_section(updater, store, theme, cx).into_any_element(),
        SettingsSection::Plugins => plugins_section(
            plugins,
            official,
            confirm_delete_plugin,
            github_input,
            github_form_open,
            store,
            theme,
            cx,
        )
        .into_any_element(),
    };

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .w(px(184.))
                        .p_2()
                        .gap(px(2.))
                        // Voltar fica no menu: um X no canto se confundiria com o da janela.
                        .child(
                            div()
                                .id("close-settings")
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .h(px(32.))
                                .px(px(10.))
                                .mb_2()
                                .rounded(px(crate::theme::radius::MD))
                                .cursor_pointer()
                                .text_size(px(13.))
                                .text_color(rgb(theme.mut_))
                                .hover(|b| b.bg(rgb(theme.hover)).text_color(rgb(theme.fg)))
                                .on_click(cx.listener(|this, _, _, cx| this.close_settings(cx)))
                                .child(icon("chevron-left", 14., theme.mut_))
                                .child(tr!("Voltar", "Back")),
                        )
                        .children(nav),
                )
                .child(
                    div()
                        .id("settings-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_5()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .w_full()
                                .max_w(px(640.))
                                .mx_auto()
                                .gap_6()
                                .child(page_header(section, theme))
                                .child(content)
                                .with_animation(
                                    SharedString::from(format!("settings-sec-{section_anim}")),
                                    motion::anim(motion::OVERLAY_MS),
                                    |el, delta| el.opacity(delta).mt(px(6. * (1. - delta))),
                                ),
                        ),
                ),
        )
        .with_animation(
            SharedString::from(format!("settings-view-open-{settings_anim}")),
            motion::anim(motion::OVERLAY_MS),
            |el, delta| el.opacity(delta).mt(px(14.0 * (1.0 - delta))),
        )
        .into_any_element()
}

pub(crate) fn voice_settings_section(
    shell: &Shell,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    use crate::speech::VoiceModel;

    let selected = shell.voice_model();
    let busy = shell.voice_download_busy();
    div()
        .debug_selector(|| "settings-voice-models".into())
        .flex()
        .flex_col()
        .gap_3()
        .children(
            VoiceModel::ALL
                .into_iter()
                .enumerate()
                .map(|(index, model)| {
                    let installed = model.ready();
                    let status = shell.voice_download_status(model);
                    let description = format!("{} · {} MB", model.languages(), model.megabytes());
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_3()
                        .rounded(px(crate::theme::radius::LG))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().font_weight(FontWeight::MEDIUM).child(model.name()))
                                .child(div().text_color(rgb(theme.mut_)).child(description))
                                .when_some(status, |row, status| {
                                    row.child(match status {
                                        Ok(percent) => div().text_color(rgb(theme.acc)).child(
                                            trf!("Baixando… {percent}%", "Downloading… {percent}%"),
                                        ),
                                        Err(error) => {
                                            div().text_color(rgb(theme.bad)).child(error.to_owned())
                                        }
                                    })
                                }),
                        )
                        .when(!installed && !busy, |row| {
                            row.child(
                                div()
                                    .id(("voice-model-download", index))
                                    .debug_selector(move || format!("voice-model-download-{index}"))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(crate::theme::radius::MD))
                                    .bg(rgb(theme.raise))
                                    .cursor_pointer()
                                    .hover(|button| button.bg(rgb(theme.hover)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.start_voice_download(model, window, cx);
                                    }))
                                    .child(tr!("Baixar", "Download")),
                            )
                        })
                        .when(model == selected, |row| {
                            row.child(
                                div()
                                    .text_color(rgb(theme.acc))
                                    .child(tr!("Selecionado", "Selected")),
                            )
                        })
                        .when(model != selected && installed, |row| {
                            row.child(
                                div()
                                    .id(("voice-model-select", index))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(crate::theme::radius::MD))
                                    .bg(rgb(theme.raise))
                                    .cursor_pointer()
                                    .hover(|button| button.bg(rgb(theme.hover)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_voice_model(model, cx)
                                    }))
                                    .child(tr!("Usar", "Use")),
                            )
                        })
                }),
        )
        .into_any_element()
}

/// Título e uma frase, iguais em todas as páginas.
fn page_header(section: SettingsSection, theme: Theme) -> Div {
    let (title, subtitle) = match section {
        SettingsSection::General => (
            tr!("Geral", "General"),
            tr!(
                "Idioma, avisos e movimento.",
                "Language, alerts and motion."
            ),
        ),
        SettingsSection::Appearance => (
            tr!("Aparência", "Appearance"),
            tr!(
                "Cores, letras e o que os plugins podem substituir.",
                "Colors, type and what plugins can replace."
            ),
        ),
        SettingsSection::Voice => (
            tr!("Voz", "Voice"),
            tr!(
                "Ditado por voz: o áudio é transcrito neste dispositivo.",
                "Voice dictation: audio is transcribed on this device."
            ),
        ),
        SettingsSection::Providers => (
            tr!("Provedores", "Providers"),
            tr!(
                "Instale, atualize e entre nas CLIs dos agentes.",
                "Install, update and sign in to agent CLIs."
            ),
        ),
        SettingsSection::Orchestration => (
            tr!("Orquestração", "Orchestration"),
            tr!(
                "Modelo reserva e perfis que dividem o trabalho.",
                "Fallback model and profiles that split the work."
            ),
        ),
        SettingsSection::Flux => (
            "Flux experimental",
            tr!(
                "O agente próprio do Flux. Ainda experimental.",
                "Flux's own agent. Still experimental."
            ),
        ),
        SettingsSection::Plugins => (
            "Plugins",
            tr!(
                "Plugins em qualquer linguagem (~/.config/flux/plugins/).",
                "Plugins in any language (~/.config/flux/plugins/)."
            ),
        ),
        SettingsSection::Browser => (
            tr!("Navegador", "Browser"),
            tr!(
                "Dados do navegador que o Flux usa.",
                "Data for the browser Flux uses."
            ),
        ),
        SettingsSection::Computer => (
            "Computer use",
            tr!(
                "O agente vendo e controlando a sua tela.",
                "The agent seeing and controlling your screen."
            ),
        ),
        SettingsSection::Updates => (
            tr!("Atualizações", "Updates"),
            tr!(
                "Versão instalada e canal.",
                "Installed version and channel."
            ),
        ),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(17.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(theme.mut_))
                .child(subtitle),
        )
}

/// Bloco com rótulo dentro de uma página.
fn computer_section(store: &Entity<Store>, theme: Theme, cx: &mut Context<Shell>) -> Div {
    let on = store.read(cx).computer_always;
    let store = store.clone();
    let title = tr!("Usar quando precisar", "Use when needed");
    let hint = if on {
        tr!(
            "Qualquer agente pode usar a sua tela quando a tarefa pedir, sem você citar nada.",
            "Any agent may use your screen when the task calls for it, without you mentioning it."
        )
    } else {
        tr!(
            "O agente só usa a tela no pedido em que você citar @computer.",
            "The agent only uses the screen in the request where you mention @computer."
        )
    };
    let row = div()
        .debug_selector(|| "computer-always".to_owned())
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .p_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.mut_))
                        .child(hint),
                ),
        )
        .child(
            Switch::new("computer-always-switch")
                .checked(on)
                .color(rgb(theme.acc))
                .accessibility_label(title)
                .on_change(move |enabled, _, cx| {
                    let enabled = *enabled;
                    store.update(cx, |store, _| store.set_computer_always(enabled));
                }),
        );
    div().child(grouped(vec![row.into_any_element()], theme))
}

fn block(label: &'static str, theme: Theme, body: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(group_label(label, theme))
        .child(body)
}

/// Linhas relacionadas num só cartão, separadas por um fio.
fn grouped(rows: Vec<AnyElement>, theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(crate::theme::radius::LG))
        .bg(rgb(theme.hover))
        .border_1()
        .border_color(rgb(theme.line))
        .children(rows.into_iter().enumerate().map(|(i, row)| {
            div()
                .when(i > 0, |d| d.border_t_1().border_color(rgb(theme.line)))
                .child(row)
        }))
}

fn notifications_section(
    (show, sound): (bool, bool),
    theme: Theme,
    cx: &mut Context<Shell>,
) -> impl IntoElement {
    let shell = cx.weak_entity();
    let row = |id: &'static str,
               title: &'static str,
               hint: &'static str,
               on: bool,
               next: fn(bool) -> (bool, bool)| {
        let shell = shell.clone();
        div()
            .debug_selector(move || id.to_owned())
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .p_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.mut_))
                            .child(hint),
                    ),
            )
            .child(
                Switch::new(id)
                    .checked(on)
                    .color(rgb(theme.acc))
                    .accessibility_label(title)
                    .on_change(move |enabled, _, cx| {
                        let (show, sound) = next(*enabled);
                        let _ = shell.update(cx, |shell, cx| {
                            shell.set_notification_prefs(show, sound, cx);
                        });
                    }),
            )
    };
    // Cada chave preserva o valor da outra.
    let show_next: fn(bool) -> (bool, bool) = if sound {
        |on| (on, true)
    } else {
        |on| (on, false)
    };
    let sound_next: fn(bool) -> (bool, bool) = if show {
        |on| (true, on)
    } else {
        |on| (false, on)
    };
    let show_row = row(
        "settings-notify",
        tr!("Mostrar notificações", "Show notifications"),
        tr!(
            "Quando um agente termina, falha ou espera você com o Flux em segundo plano.",
            "When an agent finishes, fails or waits for you with Flux in the background."
        ),
        show,
        show_next,
    );
    let sound_row = row(
        "settings-notify-sound",
        tr!("Tocar som", "Play sound"),
        tr!(
            "Um som curto junto do aviso.",
            "A short sound with the alert."
        ),
        sound,
        sound_next,
    );
    block(
        tr!("Notificações", "Notifications"),
        theme,
        grouped(
            vec![show_row.into_any_element(), sound_row.into_any_element()],
            theme,
        ),
    )
}

/// Idioma da interface; "Sistema" segue o do computador.
fn language_picker(current: Option<&str>, theme: Theme, cx: &mut Context<Shell>) -> Div {
    let options = [
        (None, flux_protocol::tr!("Sistema", "System")),
        (Some("pt-BR"), "Português"),
        (Some("en"), "English"),
    ];
    let choices: Vec<_> = options
        .into_iter()
        .map(|(value, title)| {
            let active = current == value;
            let id = format!("language-{}", value.unwrap_or("system"));
            let selector = id.clone();
            div()
                .id(SharedString::from(id))
                .debug_selector(move || selector)
                .px(px(12.))
                .py(px(4.))
                .rounded(px(crate::theme::radius::MD))
                .cursor_pointer()
                .text_size(px(12.))
                .bg(rgb(if active { theme.raise } else { theme.pane }))
                .text_color(rgb(if active { theme.fg } else { theme.mut_ }))
                .hover(|b| b.text_color(rgb(theme.fg)))
                .on_click(cx.listener(move |this, _, _, cx| this.set_language(value, cx)))
                .child(title)
        })
        .collect();
    let row = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .p_3()
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .child(flux_protocol::tr!(
                    "Idioma da interface",
                    "Interface language"
                )),
        )
        .child(
            div()
                .flex()
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(crate::theme::radius::LG))
                .bg(rgb(theme.pane))
                .children(choices),
        );
    block(
        flux_protocol::tr!("Idioma", "Language"),
        theme,
        grouped(vec![row.into_any_element()], theme),
    )
}

#[allow(clippy::too_many_arguments)]
fn appearance_section(
    theme_pref: ThemePref,
    plugin_theme: Option<&str>,
    font_family: &str,
    font_size: f32,
    active_slots: &BTreeMap<String, String>,
    plugins: &[PluginInfo],
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let appearance_opts = [
        (
            ThemePref::System,
            "Sistema",
            tr!("Sistema", "System"),
            tr!("Acompanha o tema do SO", "Follows the OS theme"),
        ),
        (
            ThemePref::Dark,
            "Escuro",
            tr!("Escuro", "Dark"),
            tr!("AMOLED preto puro", "Pure black AMOLED"),
        ),
        (
            ThemePref::Light,
            "Claro",
            tr!("Claro", "Light"),
            tr!("Branco gelo", "Ice white"),
        ),
    ];
    let theme_cards: Vec<_> = appearance_opts
        .into_iter()
        .map(|(pref, id_label, title, desc)| {
            let active = plugin_theme.is_none() && theme_pref == pref;
            div()
                .id(SharedString::from(format!("pref-{id_label}")))
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(2.))
                .p_3()
                .rounded(px(crate::theme::radius::LG))
                .cursor_pointer()
                .bg(rgb(if active { theme.raise } else { theme.hover }))
                .border_1()
                .border_color(rgb(if active { theme.acc } else { theme.line }))
                .hover(|b| b.bg(rgb(theme.raise)))
                .active(|b| b.opacity(0.8))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_theme_pref(pref, window, cx);
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().font_weight(FontWeight::MEDIUM).child(title))
                        .when(active, |r| r.child(icon("check", 13., theme.acc))),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.mut_))
                        .child(desc),
                )
        })
        .collect();

    let plugin_cards: Vec<_> = plugins
        .iter()
        .filter(|p| p.state != PluginState::Disabled)
        .flat_map(|p| p.themes.iter().map(move |t| (p, t)))
        .map(|(plugin, spec)| {
            let key = format!("{}/{}", plugin.id, spec.id);
            let active = plugin_theme == Some(key.as_str());
            let preview = Theme::from_plugin(spec);
            let swatches = [preview.bg, preview.raise, preview.fg, preview.acc];
            div()
                .id(SharedString::from(format!("theme-{key}")))
                .flex()
                .flex_col()
                .w(px(150.))
                .gap(px(6.))
                .p_2()
                .rounded(px(crate::theme::radius::LG))
                .cursor_pointer()
                .bg(rgb(if active { theme.raise } else { theme.hover }))
                .border_1()
                .border_color(rgb(if active { theme.acc } else { theme.line }))
                .hover(|b| b.bg(rgb(theme.raise)))
                .active(|b| b.opacity(0.8))
                .on_click(cx.listener(move |this, _, _, cx| this.set_plugin_theme(key.clone(), cx)))
                .child(
                    div()
                        .flex()
                        .h(px(26.))
                        .rounded(px(crate::theme::radius::MD))
                        .overflow_hidden()
                        .border_1()
                        .border_color(rgb(theme.line))
                        .children(swatches.map(|c| div().flex_1().h_full().bg(rgb(c)))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(spec.name.clone()),
                        )
                        .when(active, |r| r.child(icon("check", 13., theme.acc))),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme.mut_))
                        .child(trf!("do plugin {}", "by plugin {}", plugin.name)),
                )
        })
        .collect();
    let has_plugin_themes = !plugin_cards.is_empty();

    div()
        .flex()
        .flex_col()
        .gap_5()
        .child(block(
            tr!("Tema", "Theme"),
            theme,
            div().flex().gap_2().children(theme_cards),
        ))
        .when(has_plugin_themes, |section| {
            section.child(block(
                tr!("Temas de plugins", "Plugin themes"),
                theme,
                div().flex().flex_wrap().gap_2().children(plugin_cards),
            ))
        })
        .child(typography_block(font_family, font_size, theme, cx))
        .children(slots_selector(active_slots, plugins, theme, cx))
}

fn motion_block(
    reduced_motion: bool,
    focus: &FocusHandle,
    window: &Window,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> impl IntoElement {
    let focused = focus.is_focused(window);
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .p_3()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.fg))
                        .child(tr!("Reduzir animações", "Reduce motion")),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.mut_))
                        .child(tr!(
                            "Mantém o personagem Flux e os indicadores de atividade estáticos.",
                            "Keeps the Flux character and activity indicators static."
                        )),
                ),
        )
        .child(
            div()
                .id("settings-reduced-motion-toggle")
                .debug_selector(|| "settings-reduced-motion-toggle".to_owned())
                .p(px(3.))
                .rounded_full()
                .border_1()
                .border_color(if focused {
                    rgb(theme.acc)
                } else {
                    rgba(0x00000000)
                })
                .cursor_pointer()
                .track_focus(focus)
                .tab_index(0)
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        this.set_reduced_motion(!reduced_motion, cx);
                        cx.stop_propagation();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_reduced_motion(!reduced_motion, cx);
                }))
                .child(crate::components::switch_track(theme, reduced_motion)),
        )
}

fn typography_block(
    font_family: &str,
    font_size: f32,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> impl IntoElement {
    let font_rows: Vec<_> = FONT_OPTIONS
        .chunks(3)
        .map(|chunk| {
            let cards = chunk.iter().map(|opt| {
                let active = font_family.eq_ignore_ascii_case(opt.id);
                let preview_family = resolved_font_family(opt.id).unwrap_or(UI_FONT);
                let id = opt.id.to_owned();
                div()
                    .id(SharedString::from(format!("font-opt-{}", opt.id)))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .p_3()
                    .rounded(px(crate::theme::radius::LG))
                    .cursor_pointer()
                    .bg(rgb(if active { theme.raise } else { theme.hover }))
                    .border_1()
                    .border_color(rgb(if active { theme.acc } else { theme.line }))
                    .hover(|b| b.bg(rgb(theme.raise)))
                    .active(|b| b.opacity(0.8))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_font_family(id.clone(), cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_family(preview_family)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme.fg))
                                    .child(opt.label),
                            )
                            .when(active, |r| r.child(icon("check", 13., theme.acc))),
                    )
                    .child(
                        div()
                            .font_family(preview_family)
                            .text_size(px(11.5))
                            .text_color(rgb(theme.mut_))
                            .child("Aa Bb · 123"),
                    )
            });
            div().flex().gap_2().w_full().children(cards)
        })
        .collect();

    let can_dec = font_size > FONT_SIZE_MIN;
    let can_inc = font_size < FONT_SIZE_MAX;
    let is_default = (font_size - FONT_SIZE_DEFAULT).abs() < 0.01;
    let dec_target = font_size - FONT_SIZE_STEP;
    let inc_target = font_size + FONT_SIZE_STEP;

    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(group_label(tr!("Tipografia", "Typography"), theme))
        .child(div().flex().flex_col().gap_2().w_full().children(font_rows))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .w_full()
                .px_3()
                .py(px(10.))
                .rounded(px(crate::theme::radius::LG))
                .bg(rgb(theme.hover))
                .border_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.fg))
                                .child(tr!("Tamanho do texto", "Text size")),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme.mut_))
                                .child(tr!(
                                    "Interface e Markdown do chat",
                                    "Interface and chat Markdown"
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .when(!is_default, |r| {
                            r.child(
                                div()
                                    .id("font-size-reset")
                                    .px(px(8.))
                                    .py(px(4.))
                                    .rounded(px(crate::theme::radius::MD))
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme.mut_))
                                    .hover(|b| b.bg(rgb(theme.raise)).text_color(rgb(theme.fg)))
                                    .active(|b| b.opacity(0.75))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_font_size(FONT_SIZE_DEFAULT, cx);
                                    }))
                                    .child(tr!("Restaurar", "Reset")),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .rounded(px(crate::theme::radius::MD))
                                .bg(rgb(theme.pane))
                                .border_1()
                                .border_color(rgb(theme.line))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .id("font-size-dec")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(28.))
                                        .h(px(28.))
                                        .border_r_1()
                                        .border_color(rgb(theme.line))
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(if can_dec {
                                            theme.fg
                                        } else {
                                            theme.mut_
                                        }))
                                        .when(can_dec, |b| {
                                            b.cursor_pointer()
                                                .hover(|b| b.bg(rgb(theme.raise)))
                                                .active(|b| b.opacity(0.75))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.set_font_size(dec_target, cx);
                                                }))
                                        })
                                        .child("−"),
                                )
                                .child(
                                    div()
                                        .w(px(62.))
                                        .text_center()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(theme.fg))
                                        .child(format!("{font_size:.1} px")),
                                )
                                .child(
                                    div()
                                        .id("font-size-inc")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(28.))
                                        .h(px(28.))
                                        .border_l_1()
                                        .border_color(rgb(theme.line))
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(if can_inc {
                                            theme.fg
                                        } else {
                                            theme.mut_
                                        }))
                                        .when(can_inc, |b| {
                                            b.cursor_pointer()
                                                .hover(|b| b.bg(rgb(theme.raise)))
                                                .active(|b| b.opacity(0.75))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.set_font_size(inc_target, cx);
                                                }))
                                        })
                                        .child("+"),
                                ),
                        ),
                ),
        )
}

fn slots_selector(
    active_slots: &BTreeMap<String, String>,
    plugins: &[PluginInfo],
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<impl IntoElement> {
    let slot_rows: Vec<_> = [
        (SlotKind::Sidebar, tr!("Barra lateral", "Sidebar")),
        (SlotKind::Tabbar, tr!("Barra de abas", "Tab bar")),
        (SlotKind::Header, tr!("Cabeçalho do painel", "Panel header")),
    ]
    .into_iter()
    .filter_map(|(kind, label)| {
        let current = active_slots.get(kind.as_str()).map(String::as_str);
        let mut choices: Vec<(Option<String>, String)> =
            vec![(None, tr!("Padrão (Flux)", "Default (Flux)").into())];
        for p in plugins.iter().filter(|p| p.state != PluginState::Disabled) {
            for s in p.slots.iter().filter(|s| s.slot == kind) {
                choices.push((
                    Some(format!("{}/{}", p.id, s.id)),
                    format!("{} · {}", s.title, p.name),
                ));
            }
        }
        if choices.len() == 1 && current.is_none() {
            return None;
        }
        let pills: Vec<_> = choices
            .into_iter()
            .map(|(key, title)| {
                let selected = current == key.as_deref();
                let id_suffix = key.as_deref().unwrap_or("default").to_owned();
                div()
                    .id(SharedString::from(format!(
                        "slot-opt-{}-{id_suffix}",
                        kind.as_str()
                    )))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(crate::theme::radius::MD))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .bg(rgb(if selected { theme.raise } else { theme.hover }))
                    .border_1()
                    .border_color(rgb(if selected { theme.acc } else { theme.line }))
                    .text_color(rgb(if selected { theme.fg } else { theme.mut_ }))
                    .hover(|b| b.bg(rgb(theme.raise)).text_color(rgb(theme.fg)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_slot(kind, key.clone(), cx);
                    }))
                    .child(title)
            })
            .collect();

        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .p_3()
                .rounded(px(crate::theme::radius::LG))
                .bg(rgb(theme.hover))
                .border_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(label),
                )
                .child(div().flex().flex_wrap().gap(px(6.)).children(pills)),
        )
    })
    .collect();

    if slot_rows.is_empty() {
        return None;
    }

    Some(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.mut_))
                            .child(tr!("Áreas substituíveis por plugins", "Areas plugins can replace")),
                    )
                    .child(div().text_size(px(11.5)).text_color(rgb(theme.mut_)).child(
                        tr!(
                            "Marca Flux permanece protegida pelo núcleo. Emergência: Ctrl+Alt+Shift+R.",
                            "Flux branding stays protected by the core. Emergency: Ctrl+Alt+Shift+R."
                        ),
                    )),
            )
            .children(slot_rows),
    )
}

/// Terminal de login embutido nas Configurações.
pub(crate) fn login_panel(
    term_id: &str,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let tid = term_id.to_owned();
    let paste_id = tid.clone();
    let paste_store = store.clone();
    let done_store = store.clone();
    div()
        .flex()
        .flex_col()
        .w_full()
        .h(px(240.))
        .rounded(px(crate::theme::radius::LG))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.line))
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.focus_terminal(window, cx);
            }),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .h(px(34.))
                .px_3()
                .border_b_1()
                .border_color(rgb(theme.line))
                .child(icon("term", 13., theme.acc))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(tr!(
                            "Login: Ctrl+V cola e Enter envia. Chaves não aparecem na tela.",
                            "Login: Ctrl+V pastes, Enter sends. Keys are not shown."
                        )),
                )
                .child(
                    div()
                        .id("login-paste")
                        .debug_selector(|| "login-paste".into())
                        .px_2()
                        .py(px(3.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.raise))
                        .text_size(px(11.5))
                        .cursor_pointer()
                        .hover(|b| b.bg(rgb(theme.hover)))
                        .active(|b| b.opacity(0.75))
                        .on_click(move |_, _, cx| {
                            if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                                paste_store.update(cx, |s, _| {
                                    let bracketed = s
                                        .screens
                                        .get(&paste_id)
                                        .is_some_and(|sc| sc.bracketed_paste);
                                    let bytes = keys::paste(&text, bracketed);
                                    s.input(&paste_id, &bytes);
                                });
                            }
                        })
                        .child(tr!("Colar", "Paste")),
                )
                .child(
                    div()
                        .id("login-done")
                        .px_2()
                        .py(px(3.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.fg))
                        .text_color(rgb(theme.pane))
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(11.5))
                        .cursor_pointer()
                        .active(|b| b.opacity(0.8))
                        .on_click(move |_, _, cx| {
                            done_store.update(cx, |s, cx| s.close_login_terminal(cx));
                        })
                        .child(tr!("Concluir", "Done")),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .p_2()
                .child(terminal(store.clone(), tid, theme, true)),
        )
        .with_animation(
            SharedString::from(format!("login-term-{term_id}")),
            motion::anim(motion::OVERLAY_MS),
            |el, delta| el.opacity(delta).h(px(180. + 60. * delta)),
        )
        .into_any_element()
}

/// Os provedores de chave: id, nome na tela e uma dica sobre a chave.
fn flux_providers() -> [(&'static str, &'static str, &'static str); 6] {
    [
        (
            "openai",
            "OpenAI",
            tr!(
                "Chave em platform.openai.com, cobrada por uso.",
                "Key from platform.openai.com, billed per use."
            ),
        ),
        (
            "opencode",
            "OpenCode",
            tr!(
                "Chave do console do OpenCode (oc_sk_…), com créditos. Os modelos gratuitos só funcionam dentro do próprio OpenCode.",
                "OpenCode console key (oc_sk_…), with credits. Free models only work inside OpenCode itself."
            ),
        ),
        (
            "opencode-go",
            "OpenCode Go",
            tr!(
                "Chave do console do OpenCode com a assinatura Go.",
                "OpenCode console key with the Go subscription."
            ),
        ),
        (
            "openkodo",
            "OpenKodo",
            tr!(
                "Chave do console do OpenKodo (ok_live_…).",
                "OpenKodo console key (ok_live_…)."
            ),
        ),
        (
            "openrouter",
            "OpenRouter",
            tr!(
                "Chave em openrouter.ai/keys.",
                "Key from openrouter.ai/keys."
            ),
        ),
        (
            "custom",
            tr!("Outro", "Other"),
            tr!(
                "Qualquer servidor compatível com a API Responses da OpenAI.",
                "Any server compatible with OpenAI's Responses API."
            ),
        ),
    ]
}

/// Campos da seção; o que é digitado vive aqui até ser enviado.
pub struct FluxForm {
    /// Mostrando a entrada por chave, e não a assinatura.
    pub use_key: bool,
    pub provider: &'static str,
    pub key: Entity<InputState>,
    pub url: Entity<InputState>,
    pub filter: Entity<InputState>,
    pub scroll: ScrollHandle,
}

impl FluxForm {
    pub fn submit(&self, store: &Entity<Store>, window: &mut Window, cx: &mut Context<Shell>) {
        let key = self.key.read(cx).value().trim().to_owned();
        let url = self.url.read(cx).value().trim().to_owned();
        if key.is_empty() {
            return;
        }
        let provider = self.provider;
        let url = if provider == "custom" {
            url
        } else {
            String::new()
        };
        store.update(cx, |s, _| s.set_flux_key(provider, &key, &url));
        // A chave não fica na tela depois de enviada.
        self.key
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }
}

/// Conexão e modelo do agente próprio do Flux.
fn flux_section(
    form: &FluxForm,
    login_terminal: Option<&str>,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let state = store.read(cx);
    let flux = state.flux.clone();
    let busy = state.flux_busy;
    let error = state.flux_error.clone();
    let models: Vec<(String, String)> = state
        .model_cache
        .get("flux")
        .and_then(|options| options.iter().find(|o| o.category == "model"))
        .map(|o| {
            o.options
                .iter()
                .map(|c| (c.value.clone(), c.name.clone()))
                .collect()
        })
        .unwrap_or_default();
    let login = login_terminal.map(|term_id| login_panel(term_id, store, theme, cx));
    let query = form.filter.read(cx).value().trim().to_lowercase();

    let card = |title: &'static str| {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded(px(crate::theme::radius::LG))
            .bg(rgb(theme.hover))
            .border_1()
            .border_color(rgb(theme.line))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme.mut_))
                    .child(title),
            )
    };
    let hint = |text: &'static str| {
        div()
            .text_size(px(12.))
            .text_color(rgb(theme.mut_))
            .child(text)
    };
    let chip = |id: SharedString, label: &'static str, selected: bool| {
        div()
            .id(id)
            .px(px(12.))
            .py(px(6.))
            .rounded(px(crate::theme::radius::MD))
            .cursor_pointer()
            .text_size(px(12.5))
            .bg(rgb(if selected { theme.raise } else { theme.pane }))
            .border_1()
            .border_color(rgb(if selected { theme.fg } else { theme.line }))
            .hover(|b| b.bg(rgb(theme.raise)))
            .active(|b| b.opacity(0.8))
            .child(label)
    };
    let primary = |id: &'static str, label: &'static str| {
        div()
            .id(id)
            .flex_none()
            .px(px(14.))
            .py(px(7.))
            .rounded(px(crate::theme::radius::MD))
            .cursor_pointer()
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .bg(rgb(theme.fg))
            .text_color(rgb(theme.pane))
            .active(|b| b.opacity(0.8))
            .child(label)
    };

    // 1. As contas ligadas; todas ficam disponíveis no seletor de modelos.
    let current = card(tr!("CONECTADAS", "CONNECTED"));
    let current = if flux.connections.is_empty() {
        current.child(hint(tr!(
            "Nenhuma conta ainda. Escolha abaixo como conectar.",
            "No account yet. Pick how to connect below."
        )))
    } else {
        current
            .children(flux.connections.iter().map(|account| {
                let name = flux_account(&account.id);
                let (title, detail) = if account.id == "chatgpt" {
                    (
                        tr!("Assinatura do ChatGPT", "ChatGPT subscription").to_owned(),
                        account.email.clone(),
                    )
                } else {
                    (
                        format!("{name} · {}", tr!("chave de API", "API key")),
                        account.base_url.clone(),
                    )
                };
                let store = store.clone();
                let id = account.id.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_none()
                            .size(px(8.))
                            .rounded_full()
                            .bg(rgb(theme.ok)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                            .when(!detail.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(theme.mut_))
                                        .child(detail),
                                )
                            }),
                    )
                    .child(
                        chip(
                            SharedString::from(format!("flux-logout-{}", account.id)),
                            tr!("Desconectar", "Disconnect"),
                            false,
                        )
                        .on_click(move |_, _, cx| store.update(cx, |s, _| s.flux_logout(&id))),
                    )
            }))
            .child(hint(tr!(
                "No seletor de modelos, o nome depois do ponto diz de qual conta é cada um.",
                "In the model selector, the name after the dot tells which account each one is."
            )))
    };

    // 2. Como conectar.
    let tab = |id: &'static str, label: &'static str, use_key: bool| {
        chip(id.into(), label, form.use_key == use_key).on_click(cx.listener(
            move |this, _, _, cx| {
                this.flux_form.use_key = use_key;
                cx.notify();
            },
        ))
    };
    let connect = card(tr!("ADICIONAR CONTA", "ADD ACCOUNT")).child(
        div()
            .flex()
            .gap(px(6.))
            .child(tab(
                "flux-tab-chatgpt",
                tr!("Assinatura do ChatGPT", "ChatGPT subscription"),
                false,
            ))
            .child(tab("flux-tab-key", tr!("Chave de API", "API key"), true)),
    );
    let connect = if form.use_key {
        let providers = flux_providers();
        let chosen = providers
            .iter()
            .find(|p| p.0 == form.provider)
            .copied()
            .unwrap_or(providers[0]);
        let chips: Vec<_> = providers
            .iter()
            .map(|&(id, name, _)| {
                chip(
                    SharedString::from(format!("flux-provider-{id}")),
                    name,
                    form.provider == id,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.flux_form.provider = id;
                    cx.notify();
                }))
            })
            .collect();
        let paste_target = form.key.clone();
        connect
            .child(hint(tr!("1. De quem é a chave?", "1. Whose key is it?")))
            .child(div().flex().flex_wrap().gap(px(6.)).children(chips))
            .child(hint(chosen.2))
            .when(form.provider == "custom", |col| {
                col.child(Input::new(&form.url))
            })
            .child(hint(tr!("2. Cole a chave", "2. Paste the key")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(|| "flux-key".into())
                            .child(Input::new(&form.key).mask_toggle()),
                    )
                    .child(
                        chip("flux-paste".into(), tr!("Colar", "Paste"), false).on_click(
                            move |_, window, cx| {
                                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text())
                                {
                                    paste_target.update(cx, |input, cx| {
                                        input.set_value(text.trim().to_owned(), window, cx)
                                    });
                                }
                            },
                        ),
                    )
                    .child(
                        primary(
                            "flux-connect",
                            if busy {
                                tr!("Conferindo…", "Checking…")
                            } else {
                                tr!("Conectar", "Connect")
                            },
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.flux_form.submit(&this.store, window, cx);
                        })),
                    ),
            )
            .children(error.map(|error| {
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme.bad))
                    .child(error)
            }))
    } else {
        let store = store.clone();
        connect
            .child(hint(tr!(
                "Usa os limites do seu plano. O login abre no navegador; não há código para colar.",
                "Uses your plan limits. Sign-in opens in the browser; there is no code to paste."
            )))
            .child(
                div().flex().child(
                    primary(
                        "flux-chatgpt",
                        tr!("Entrar com ChatGPT", "Sign in with ChatGPT"),
                    )
                    .on_click(move |_, _, cx| {
                        store.update(cx, |s, cx| s.flux_login("chatgpt", cx))
                    }),
                ),
            )
            .children(login)
    };

    // 3. Modelo, com busca: alguns provedores têm mais de cem.
    let row = |id: SharedString, label: String, value: Option<String>| {
        let store = store.clone();
        let selected = flux.model == value.as_deref().unwrap_or_default();
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(crate::theme::radius::MD))
            .cursor_pointer()
            .text_size(px(12.5))
            .when(selected, |b| b.bg(rgb(theme.raise)))
            .hover(|b| b.bg(rgb(theme.raise)))
            .child(div().flex_1().min_w_0().child(label))
            .when(selected, |b| b.child("✓"))
            .on_click(move |_, _, cx| store.update(cx, |s, _| s.set_flux_model(value.as_deref())))
    };
    let model = card(tr!(
        "MODELO DAS CONVERSAS NOVAS",
        "MODEL FOR NEW CONVERSATIONS"
    ));
    let model = if models.is_empty() {
        model.child(hint(tr!(
            "Conecte para ver os modelos da sua conta.",
            "Connect to see your account's models."
        )))
    } else {
        let rows: Vec<_> = std::iter::once(row(
            "flux-model-none".into(),
            tr!("Escolher em cada conversa", "Pick in each conversation").to_owned(),
            None,
        ))
        .chain(
            models
                .iter()
                .filter(|(value, name)| {
                    query.is_empty()
                        || value.to_lowercase().contains(&query)
                        || name.to_lowercase().contains(&query)
                })
                .map(|(value, name)| {
                    row(
                        SharedString::from(format!("flux-model-{value}")),
                        name.clone(),
                        Some(value.clone()),
                    )
                }),
        )
        .collect();
        model
            .when(models.len() > 8, |col| col.child(Input::new(&form.filter)))
            .child(
                // A barra fica sempre à vista, para mostrar que há mais modelos abaixo.
                div()
                    .relative()
                    .child(
                        div()
                            .id("flux-models")
                            .debug_selector(|| "flux-models".into())
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .max_h(px(280.))
                            .pr(px(14.))
                            .overflow_y_scroll()
                            .track_scroll(&form.scroll)
                            .children(rows),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .child(Scrollbar::vertical(&form.scroll).mode(ScrollbarMode::Always)),
                    ),
            )
    };

    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(current)
        .child(connect)
        .child(model)
}

#[allow(clippy::too_many_arguments)]
fn providers_section(
    providers: &[Provider],
    account_base: &str,
    account_input: &Entity<InputState>,
    login_terminal: Option<&str>,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> impl IntoElement {
    let agents = store.read(cx).agents.clone();
    let provider_rows: Vec<_> = providers
        .iter()
        // Um daemon anterior não lista agentes: nesse caso ficam as linhas de sempre.
        .filter(|p| !agents.iter().any(|a| a.id == p.id))
        .map(|p| {
            let name = provider_display(p);
            let ico = provider_icon_for(p);
            let status = if p.available {
                if p.custom_account {
                    tr!("Conta adicional", "Extra account")
                } else {
                    tr!("Instalada", "Installed")
                }
            } else {
                tr!("Não encontrada", "Not found")
            };
            let remove_btn = p.custom_account.then(|| {
                let id = p.id.clone();
                let target = store.clone();
                icon_button(
                    SharedString::from(format!("rm-acc-{}", p.id)),
                    theme,
                    "x",
                    tr!("Remover conta", "Remove account"),
                )
                .on_click(move |_, _, cx| target.update(cx, |s, cx| s.remove_account(&id, cx)))
            });

            div()
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .h(px(44.))
                .child(icon(
                    ico,
                    15.,
                    if p.available { theme.acc } else { theme.mut_ },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_weight(FontWeight::MEDIUM)
                        .child(name),
                )
                .children(remove_btn)
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(if p.available { theme.ok } else { theme.mut_ }))
                        .child(status),
                )
                .into_any_element()
        })
        .collect();

    let base_choices: Vec<_> = ["claude", "codex", "antigravity", "opencode", "pi", "flux"]
        .into_iter()
        .filter(|id| providers.iter().any(|p| p.id == *id && p.available))
        .map(|id| {
            let selected = account_base == id;
            div()
                .id(SharedString::from(format!("acc-base-{id}")))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(crate::theme::radius::MD))
                .cursor_pointer()
                .text_size(px(12.))
                .bg(rgb(if selected { theme.raise } else { theme.pane }))
                .border_1()
                .border_color(rgb(if selected { theme.acc } else { theme.line }))
                .hover(|b| b.bg(rgb(theme.raise)))
                .active(|b| b.opacity(0.8))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.account_base = id.to_owned();
                    cx.notify();
                }))
                .child(icon(
                    provider_icon(id),
                    13.,
                    if selected { theme.acc } else { theme.mut_ },
                ))
                .child(provider_label(id))
        })
        .collect();

    let add_form = div()
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .rounded(px(crate::theme::radius::LG))
        .bg(rgb(theme.hover))
        .border_1()
        .border_color(rgb(theme.line))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(tr!("Adicionar outra conta", "Add another account")),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(theme.mut_))
                        .child(tr!(
                            "Cria um perfil isolado para a CLI escolhida e inicia o login abaixo.",
                            "Creates an isolated profile for the chosen CLI and starts login below."
                        )),
                ),
        )
        .child(div().flex().flex_wrap().gap(px(6.)).children(base_choices))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .px_2()
                        .py(px(3.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.pane))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .child(Input::new(account_input).appearance(false)),
                )
                .child(
                    div()
                        .id("btn-add-account")
                        .px_3()
                        .py(px(7.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.fg))
                        .text_color(rgb(theme.pane))
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.5))
                        .cursor_pointer()
                        .active(|b| b.opacity(0.8))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_account(window, cx);
                        }))
                        .child(tr!("Adicionar", "Add")),
                ),
        );

    let embedded_login = login_terminal.map(|term_id| login_panel(term_id, store, theme, cx));

    div()
        .flex()
        .flex_col()
        .gap_5()
        .when(!agents.is_empty(), |page| {
            page.child(block(
                tr!("Agentes", "Agents"),
                theme,
                agent_list(&agents, store, theme),
            ))
        })
        .when(!provider_rows.is_empty(), |page| {
            page.child(block(
                tr!("Outros provedores e contas", "Other providers and accounts"),
                theme,
                grouped(provider_rows, theme),
            ))
        })
        .child(add_form)
        .children(embedded_login)
}

fn orchestrators_section(
    orchestrators: &[OrchestratorSpec],
    confirm_delete_orch: Option<&str>,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let reload_orch_store = store.clone();
    let orch_rows: Vec<_> =
        orchestrators
            .iter()
            .map(|spec| {
                let oid = spec.id.clone();
                let confirming = confirm_delete_orch == Some(spec.id.as_str());
                let actions: AnyElement = if confirming {
                    let del_id = oid.clone();
                    let del_store = store.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .id(SharedString::from(format!("orch-del-ok-{oid}")))
                                .px(px(8.))
                                .py(px(3.))
                                .rounded(px(crate::theme::radius::MD))
                                .bg(rgb(theme.bad))
                                .text_color(rgb(crate::theme::fixed::ON_SCRIM))
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.confirm_delete_orch = None;
                                    del_store.update(cx, |s, _| s.delete_orchestrator(&del_id));
                                    cx.notify();
                                }))
                                .child(tr!("Remover", "Remove")),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("orch-del-cancel-{oid}")))
                                .px(px(8.))
                                .py(px(3.))
                                .rounded(px(crate::theme::radius::MD))
                                .bg(rgb(theme.raise))
                                .text_color(rgb(theme.fg))
                                .text_size(px(11.))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_delete_orch = None;
                                    cx.notify();
                                }))
                                .child(tr!("Cancelar", "Cancel")),
                        )
                        .into_any_element()
                } else {
                    let ask_id = oid.clone();
                    icon_button(
                        SharedString::from(format!("orch-del-{}", spec.id)),
                        theme,
                        "trash",
                        tr!("Excluir orquestrador", "Delete orchestrator"),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_delete_orch = Some(ask_id.clone());
                        cx.notify();
                    }))
                    .into_any_element()
                };

                let planner_model = spec
                    .planner
                    .model
                    .as_deref()
                    .unwrap_or(tr!("padrão", "default"));
                let planner_effort = spec.planner.effort.as_deref();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p_3()
                    .rounded(px(crate::theme::radius::LG))
                    .bg(rgb(theme.hover))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.))
                                    .child(spec.name.clone()),
                            )
                            .child(div().flex_1())
                            .child(actions),
                    )
                    .when(!spec.description.trim().is_empty(), |card| {
                        card.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme.mut_))
                                .child(spec.description.clone()),
                        )
                    })
                    .children(spec.error.as_ref().map(|err| {
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.bad))
                            .child(err.clone())
                    }))
                    .when(spec.error.is_none(), |card| {
                        card.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(px(11.5))
                                .child(
                                    div()
                                        .text_color(rgb(theme.mut_))
                                        .child(tr!("Planejador:", "Planner:")),
                                )
                                .child(div().text_color(rgb(theme.fg)).child(format!(
                                    "{} · {}",
                                    spec.planner.provider, planner_model
                                )))
                                .when_some(planner_effort, |r, eff| {
                                    r.child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(crate::theme::radius::SM))
                                            .bg(rgb(theme.raise))
                                            .text_size(px(10.5))
                                            .text_color(rgb(theme.mut_))
                                            .child(eff.to_owned()),
                                    )
                                }),
                        )
                        .children(spec.roles.iter().map(|role| {
                            let rmodel = role.model.as_deref().unwrap_or(tr!("padrão", "default"));
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(px(11.5))
                                .child(
                                    div()
                                        .text_color(rgb(theme.mut_))
                                        .child(format!("{}:", role.name)),
                                )
                                .child(
                                    div()
                                        .text_color(rgb(theme.fg))
                                        .child(format!("{} · {}", role.provider, rmodel)),
                                )
                                .when_some(role.effort.as_deref(), |r, eff| {
                                    r.child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(crate::theme::radius::SM))
                                            .bg(rgb(theme.raise))
                                            .text_size(px(10.5))
                                            .text_color(rgb(theme.mut_))
                                            .child(eff.to_owned()),
                                    )
                                })
                                .when(role.isolation == "worktree", |r| {
                                    r.child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(crate::theme::radius::SM))
                                            .bg(rgb(theme.raise))
                                            .border_1()
                                            .border_color(rgb(theme.acc))
                                            .text_size(px(10.))
                                            .text_color(rgb(theme.acc))
                                            .child("worktree"),
                                    )
                                })
                        }))
                    })
            })
            .collect();

    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr!("Orquestradores", "Orchestrators")),
                        )
                        .child(div().text_size(px(12.)).text_color(rgb(theme.mut_)).child(
                            tr!(
                                "Perfis salvos em ~/.config/flux/orchestrators/ (crie com @flux-orchestration).",
                                "Profiles saved in ~/.config/flux/orchestrators/ (create with @flux-orchestration)."
                            ),
                        )),
                )
                .child(
                    icon_button(
                        "orch-reload",
                        theme,
                        "refresh",
                        tr!("Recarregar orquestradores", "Reload orchestrators"),
                    )
                        .on_click(move |_, _, cx| {
                            reload_orch_store.update(cx, |s, _| s.reload_orchestrators())
                        }),
                ),
        )
        .when(orch_rows.is_empty(), |col| {
            col.child(
                div()
                    .p_3()
                    .rounded(px(crate::theme::radius::LG))
                    .bg(rgb(theme.hover))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .text_size(px(12.))
                    .text_color(rgb(theme.mut_))
                    .child(tr!(
                        "Nenhum orquestrador salvo ainda. Use @flux-orchestration no chat para criar.",
                        "No saved orchestrators yet. Use @flux-orchestration in chat to create one."
                    )),
            )
        })
        .when(!orch_rows.is_empty(), |col| {
            col.child(div().flex().flex_col().gap(px(6.)).children(orch_rows))
        })
}

/// Escolha do modelo reserva em dois passos: provedor e depois modelo.
fn reserve_block(
    providers: &[Provider],
    store: &Entity<Store>,
    theme: Theme,
    cx: &Context<Shell>,
) -> Div {
    let state = store.read(cx);
    let chosen = state.reserve.clone();
    let editable = state.ui_privileged;
    let selected = chosen
        .provider
        .as_deref()
        .and_then(|id| providers.iter().find(|p| p.id == id));
    let models = selected.and_then(|p| {
        state
            .model_cache
            .get(&p.id)
            .unwrap_or(&p.config_options)
            .iter()
            .find(|o| o.id == "model")
            .map(|o| o.options.clone())
    });

    let pill =
        |key: String, label: String, on: bool, provider: Option<String>, model: Option<String>| {
            let target = store.clone();
            let selector = key.clone();
            div()
                .id(SharedString::from(key))
                .debug_selector(move || selector)
                .px(px(10.))
                .py(px(5.))
                .rounded(px(crate::theme::radius::MD))
                .text_size(px(12.))
                .bg(rgb(if on { theme.raise } else { theme.pane }))
                .border_1()
                .border_color(rgb(if on { theme.acc } else { theme.line }))
                .when(editable, |el| {
                    el.cursor_pointer()
                        .hover(|b| b.bg(rgb(theme.raise)))
                        .active(|b| b.opacity(0.8))
                        .on_click(move |_, _, cx| {
                            target.update(cx, |s, _| {
                                s.set_reserve(provider.as_deref(), model.as_deref())
                            })
                        })
                })
                .child(label)
        };

    let none = pill(
        "reserve-provider-none".into(),
        tr!("Nenhum", "None").into(),
        chosen.provider.is_none(),
        None,
        None,
    );
    let provider_pills: Vec<_> = providers
        .iter()
        .filter(|p| p.available)
        .map(|p| {
            pill(
                format!("reserve-provider-{}", p.id),
                provider_display(p),
                chosen.provider.as_deref() == Some(p.id.as_str()),
                Some(p.id.clone()),
                None,
            )
        })
        .collect();
    let model_pills: Vec<_> = selected
        .map(|p| {
            let default = pill(
                "reserve-model-default".into(),
                tr!("Padrão do provedor", "Provider default").into(),
                chosen.model.is_none(),
                Some(p.id.clone()),
                None,
            );
            let offered = models.iter().flatten().map(|m| {
                pill(
                    format!("reserve-model-{}", m.value),
                    m.name.clone(),
                    chosen.model.as_deref() == Some(m.value.as_str()),
                    Some(p.id.clone()),
                    Some(m.value.clone()),
                )
            });
            std::iter::once(default).chain(offered).collect()
        })
        .unwrap_or_default();

    let current = match &chosen.provider {
        Some(id) => trf!(
            "Atual: {} · {}",
            "Current: {} · {}",
            selected.map_or_else(|| id.clone(), provider_display),
            chosen
                .model
                .as_deref()
                .unwrap_or(tr!("Padrão do provedor", "Provider default"))
        ),
        None => tr!("Atual: nenhum", "Current: none").to_owned(),
    };
    let note = |text: &'static str| {
        div()
            .text_size(px(11.5))
            .text_color(rgb(theme.mut_))
            .child(text)
    };

    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(crate::theme::radius::LG))
        .bg(rgb(theme.hover))
        .border_1()
        .border_color(rgb(theme.line))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child(tr!("Modelo reserva", "Fallback model")),
        )
        .child(note(tr!(
            "Usado só quando um turno falha ou a cota acaba. A troca é avisada na conversa e o histórico vai como texto.",
            "Used only when a turn fails or quota runs out. The switch is announced in the chat and the history is sent as text."
        )))
        .child(div().text_size(px(12.)).child(current))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .child(none)
                .children(provider_pills),
        )
        .when(selected.is_some(), |col| {
            col.child(div().flex().flex_wrap().gap(px(6.)).children(model_pills))
        })
        .when(selected.is_some() && models.is_none(), |col| {
            col.child(note(
                tr!(
                    "Os modelos aparecem depois que o provedor carregar o catálogo.",
                    "Models appear after the provider loads the catalog."
                ),
            ))
        })
        .when(chosen.source.as_deref() == Some("config"), |col| {
            col.child(note(tr!("Definido em config.toml.", "Set in config.toml.")))
        })
        .when(!editable, |col| {
            col.child(note(tr!(
                "Para alterar, reinicie o Flux por esta janela.",
                "To change it, restart Flux from this window."
            )))
        })
}

fn group_label(label: &'static str, theme: Theme) -> Div {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.mut_))
        .child(label)
}

/// Atualização esperando o usuário, ou a versão anterior para voltar.
fn version_row(p: &PluginInfo, busy: bool, store: &Entity<Store>, theme: Theme) -> Option<Div> {
    let (text, label, rollback) = match (&p.pending_version, &p.previous_version) {
        (Some(next), _) => (
            trf!(
                "Atualização pendente: v{} → v{}",
                "Update pending: v{} → v{}",
                p.version,
                next
            ),
            tr!("Atualizar", "Update").to_owned(),
            false,
        ),
        (None, Some(previous)) => (
            trf!("Versão anterior: v{}", "Previous version: v{}", previous),
            tr!("Restaurar", "Restore").to_owned(),
            true,
        ),
        (None, None) => return None,
    };
    let id = p.id.clone();
    let target = store.clone();
    Some(
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(11.5))
            .text_color(rgb(if rollback { theme.mut_ } else { theme.fg }))
            .child(div().flex_1().child(text))
            .when(!busy, |row| {
                row.child(
                    div()
                        .id(SharedString::from(format!("plg-swap-{}", p.id)))
                        .debug_selector({
                            let id = p.id.clone();
                            move || format!("plg-swap-{id}")
                        })
                        .px_2()
                        .py_1()
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.raise))
                        .cursor_pointer()
                        .child(label)
                        .on_click(move |_, _, cx| {
                            target.update(cx, |s, _| s.swap_plugin_version(&id, rollback))
                        }),
                )
            }),
    )
}

/// Amostra das cores antes de ativar: fundo, painel, destaque e texto.
fn theme_preview(plugin_theme: &PluginTheme, theme: Theme) -> Div {
    let colors = Theme::from_plugin(plugin_theme);
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .gap(px(3.))
                .p(px(3.))
                .rounded(px(crate::theme::radius::SM))
                .bg(rgb(colors.bg))
                .border_1()
                .border_color(rgb(theme.line))
                .children(
                    [colors.pane, colors.raise, colors.acc, colors.fg]
                        .map(|color| div().size(px(12.)).rounded_full().bg(rgb(color))),
                ),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(theme.mut_))
                .child(plugin_theme.name.clone()),
        )
}

#[allow(clippy::too_many_arguments)]
fn plugins_section(
    plugins: &[PluginInfo],
    official: &[OfficialPlugin],
    confirm_delete_plugin: Option<&str>,
    github_input: &Entity<InputState>,
    github_form_open: bool,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> impl IntoElement {
    let reload_store = store.clone();
    let (github_busy, github_error, github_installed, github_updates, ui_privileged) = {
        let state = store.read(cx);
        (
            state.github_busy,
            state.github_error.clone(),
            state.github_installed.clone(),
            state.github_updates.clone(),
            state.ui_privileged,
        )
    };
    let has_confirmation = github_installed.is_some();
    let rows: Vec<_> = plugins
        .iter()
        .map(|p| {
            let (status_txt, status_col) = match p.state {
                PluginState::Running => (tr!("Ativo", "Active"), theme.ok),
                PluginState::Stopped => (tr!("Pronto", "Ready"), theme.mut_),
                PluginState::Crashed => (tr!("Erro", "Error"), theme.bad),
                PluginState::Disabled => (tr!("Desativado", "Disabled"), theme.mut_),
            };
            let open_btn = p
                .blocks
                .first()
                .filter(|_| p.state != PluginState::Disabled)
                .map(|blk| {
                    let pid = p.id.clone();
                    let bid = blk.id.clone();
                    div()
                        .id(SharedString::from(format!("plg-open-{}", p.id)))
                        .px(px(9.))
                        .py(px(4.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.raise))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(11.5))
                        .cursor_pointer()
                        .hover(|b| b.border_color(rgb(theme.acc)))
                        .active(|b| b.opacity(0.75))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close_settings(cx);
                            this.store
                                .update(cx, |s, _| s.open_plugin_block(&pid, &bid));
                        }))
                        .child(tr!("Abrir", "Open"))
                });
            let restart_btn = (p.state == PluginState::Running || p.state == PluginState::Crashed)
                .then(|| {
                    let pid = p.id.clone();
                    let target = store.clone();
                    icon_button(
                        SharedString::from(format!("plg-rst-{}", p.id)),
                        theme,
                        "refresh",
                        tr!("Reiniciar plugin", "Restart plugin"),
                    )
                    .on_click(move |_, _, cx| target.update(cx, |s, _| s.plugin_restart(&pid)))
                });
            let delete_ctrl: AnyElement = if p.removable {
                if confirm_delete_plugin == Some(p.id.as_str()) {
                    let del_id = p.id.clone();
                    let del_store = store.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .id(SharedString::from(format!("plg-del-ok-{}", p.id)))
                                .px(px(8.))
                                .py(px(3.))
                                .rounded(px(crate::theme::radius::MD))
                                .bg(rgb(theme.bad))
                                .text_color(rgb(crate::theme::fixed::ON_SCRIM))
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.confirm_delete_plugin = None;
                                    del_store.update(cx, |s, _| s.delete_plugin(&del_id));
                                    cx.notify();
                                }))
                                .child(tr!("Remover", "Remove")),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("plg-del-cancel-{}", p.id)))
                                .px(px(8.))
                                .py(px(3.))
                                .rounded(px(crate::theme::radius::MD))
                                .bg(rgb(theme.raise))
                                .text_color(rgb(theme.fg))
                                .text_size(px(11.))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_delete_plugin = None;
                                    cx.notify();
                                }))
                                .child(tr!("Cancelar", "Cancel")),
                        )
                        .into_any_element()
                } else {
                    let ask_id = p.id.clone();
                    icon_button(
                        SharedString::from(format!("plg-del-{}", p.id)),
                        theme,
                        "trash",
                        tr!("Remover plugin", "Remove plugin"),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_delete_plugin = Some(ask_id.clone());
                        cx.notify();
                    }))
                    .into_any_element()
                }
            } else {
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(crate::theme::radius::SM))
                    .bg(rgb(theme.raise))
                    .text_size(px(10.5))
                    .text_color(rgb(theme.mut_))
                    .child(tr!("Externo", "External"))
                    .into_any_element()
            };
            let toggle_id = p.id.clone();
            let toggle_store = store.clone();
            let is_disabled = p.state == PluginState::Disabled;
            let confirming_install = github_installed
                .as_ref()
                .is_some_and(|info| info["id"] == p.id);
            let toggle = Switch::new(SharedString::from(format!("plg-tog-{}", p.id)))
                .checked(!is_disabled)
                .disabled(github_busy || confirming_install)
                .color(rgb(theme.acc))
                .accessibility_label(format!("Plugin {}", p.name))
                .tooltip(if is_disabled {
                    tr!("Ativar", "Enable")
                } else {
                    tr!("Desativar", "Disable")
                })
                .on_change(move |enabled, _, cx| {
                    toggle_store.update(cx, |s, _| {
                        if *enabled {
                            s.plugin_enable(&toggle_id);
                        } else {
                            s.plugin_disable(&toggle_id);
                        }
                    });
                });

            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .p_3()
                .rounded(px(crate::theme::radius::LG))
                .bg(rgb(theme.hover))
                .border_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(13.))
                                .child(p.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme.mut_))
                                .child(format!("v{}", p.version)),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(status_col))
                                .child(status_txt),
                        )
                        .children(open_btn)
                        .children(restart_btn)
                        .child(delete_ctrl)
                        .child(toggle),
                )
                .children(version_row(p, github_busy, store, theme))
                .children(github_updates.iter().find(|v| v["id"] == p.id).map(|info| {
                    let id = p.id.clone();
                    let target = store.clone();
                    let available = info["available"] == true;
                    let modified = info["modified"] == true;
                    let text = if let Some(error) = info["error"].as_str() {
                        trf!(
                            "Não foi possível verificar atualizações: {}",
                            "Could not check for updates: {}",
                            error
                        )
                    } else if available && modified {
                        tr!(
                            "Atualização bloqueada: há alterações locais.",
                            "Update blocked: local changes detected."
                        )
                        .into()
                    } else if available {
                        trf!(
                            "Nova versão {} disponível",
                            "New version {} available",
                            info["remote_version"].as_str().unwrap_or_default()
                        )
                    } else {
                        tr!("Plugin atualizado", "Plugin up to date").into()
                    };
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(11.5))
                        .text_color(rgb(if modified { theme.warn } else { theme.mut_ }))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .children(
                                    info["url"].as_str().map(|url| div().child(url.to_owned())),
                                )
                                .child(text),
                        )
                        .when(available && !modified && !github_busy, |row| {
                            row.child(
                                div()
                                    .id(SharedString::from(format!("github-update-{id}")))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(crate::theme::radius::MD))
                                    .bg(rgb(theme.raise))
                                    .cursor_pointer()
                                    .child(tr!("Atualizar", "Update"))
                                    .on_click(move |_, _, cx| {
                                        target.update(cx, |s, _| s.github_update(&id))
                                    }),
                            )
                        })
                }))
                .when(!p.description.is_empty(), |card| {
                    card.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme.mut_))
                            .child(p.description.clone()),
                    )
                })
                .children(p.themes.iter().map(|t| theme_preview(t, theme)))
                .children(p.warnings.iter().map(|warning| {
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme.warn))
                        .child(warning.clone())
                }))
                .children(p.error.as_ref().map(|err| {
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.bad))
                        .child(err.clone())
                }))
                .when(p.instructions, |card| {
                    card.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme.mut_))
                            .child(tr!(
                                "Ligado, envia instruções aos agentes.",
                                "When enabled, sends instructions to agents."
                            )),
                    )
                })
                .when(!p.keybindings.is_empty(), |card| {
                    let labels = p
                        .keybindings
                        .iter()
                        .map(|kb| crate::state::format_shortcut_label(&kb.keys))
                        .collect::<Vec<_>>()
                        .join(" · ");
                    card.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme.mut_))
                            .child(trf!("Atalhos: {}", "Shortcuts: {}", labels)),
                    )
                })
                .children(p.keybinding_conflicts.iter().map(|conflict| {
                    div()
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.raise))
                        .border_1()
                        .border_color(rgb(theme.warn))
                        .text_size(px(11.))
                        .text_color(rgb(theme.warn))
                        .child(trf!(
                            "Conflito de atalho: {} ({})",
                            "Shortcut conflict: {} ({})",
                            crate::state::format_shortcut_label(&conflict.keys),
                            conflict.reason
                        ))
                }))
        })
        .collect();
    let empty = rows.is_empty();

    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .child(div().flex().items_center().gap_2()
                    .child(div().id("github-open").px_2().py_1().rounded(px(crate::theme::radius::MD)).bg(rgb(theme.raise))
                        .cursor_pointer().child(tr!("Adicionar por URL", "Add by URL"))
                        .on_click(cx.listener(|this, _, _, cx| { this.github_form_open = true; cx.notify(); })))
                    .child(icon_button("plg-reload", theme, "refresh", tr!("Recarregar plugins", "Reload plugins")).on_click(
                        move |_, _, cx| reload_store.update(cx, |s, _| s.plugin_reload()),
                    ))),
        )
        .child(group_label(tr!("Oficiais", "Official"), theme))
        .children(official.iter().map(|plugin| {
            let confirming = confirm_delete_plugin == Some(&format!("official:{}", plugin.id));
            official_card(plugin, confirming, store, theme, cx)
        }))
        .child(group_label(tr!("Seus plugins", "Your plugins"), theme))
        .children(github_error.map(|error| div().debug_selector(|| "github-error".into()).text_color(rgb(theme.bad)).child(error)))
        .when(github_form_open || github_installed.is_some(), |section| section.child(
            div().flex().flex_col().gap_2().p_3().rounded(px(crate::theme::radius::LG)).border_1().border_color(rgb(theme.line))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(tr!("Adicionar por URL do GitHub", "Add from GitHub URL")))
                .child(div().text_size(px(11.5)).text_color(rgb(theme.mut_)).child(tr!(
                    "Repositório público com plugin.toml na raiz da branch padrão.",
                    "Public repository with plugin.toml at the root of the default branch."
                )))
                .when(!has_confirmation, |form| form.child(div().flex().gap_2().items_center()
                    .child(div().flex_1().px_2().rounded(px(crate::theme::radius::MD)).bg(rgb(theme.pane)).child(Input::new(github_input).appearance(false)))
                    .child({ let input = github_input.clone(); let target = store.clone();
                        div().id("github-install").px_3().py_1().rounded(px(crate::theme::radius::MD)).bg(rgb(theme.raise))
                            .cursor_pointer().child(if github_busy { tr!("Aguarde…", "Please wait…") } else { tr!("Adicionar", "Add") })
                            .on_click(move |_, _, cx| { let url = input.read(cx).value().to_string(); target.update(cx, |s, _| s.github_install(&url)); })
                    })))
                .when(!ui_privileged, |el| el.child(div().text_color(rgb(theme.warn)).child(tr!(
                    "Instalação disponível no canal privado da interface.",
                    "Installation available on the app's private channel."
                ))))
                .children(github_installed.map(|info| {
                    let id = info["id"].as_str().unwrap_or_default().to_owned();
                    let activate_store = store.clone();
                    let dismiss_store = store.clone();
                    div().flex().flex_col().gap_2()
                        .child(format!("{} · {}", info["name"].as_str().unwrap_or_default(), info["url"].as_str().unwrap_or_default()))
                        .child(tr!(
                            "Este plugin executa código no seu computador. Deseja ativá-lo?",
                            "This plugin runs code on your computer. Do you want to enable it?"
                        ))
                        .child(div().flex().gap_2()
                            .child(div().id("github-leave-disabled").debug_selector(|| "github-leave-disabled".into()).px_2().py_1().rounded(px(crate::theme::radius::MD)).bg(rgb(theme.raise)).cursor_pointer().child(tr!("Manter desativado", "Keep disabled"))
                                .on_click(move |_, _, cx| dismiss_store.update(cx, |s, _| s.github_installed = None)))
                            .child(div().id("github-activate").debug_selector(|| "github-activate".into()).px_2().py_1().rounded(px(crate::theme::radius::MD)).bg(rgb(theme.fg)).text_color(rgb(theme.pane)).cursor_pointer().child(tr!("Ativar plugin", "Enable plugin"))
                                .on_click(move |_, _, cx| activate_store.update(cx, |s, _| s.github_activate(&id)))))
                }))
                .when(!github_busy && !has_confirmation, |form| form.child(div().id("github-cancel").cursor_pointer()
                    .text_size(px(11.5)).text_color(rgb(theme.mut_)).child(tr!("Fechar", "Close"))
                    .on_click(cx.listener(|this, _, _, cx| { this.github_form_open = false; cx.notify(); }))))
        ))
        .child({ let target = store.clone(); div().id("github-check").cursor_pointer().text_size(px(11.5)).text_color(rgb(theme.acc))
            .child(if github_busy {
                tr!("Verificando ou instalando…", "Checking or installing…")
            } else {
                tr!("Verificar atualizações", "Check for updates")
            })
            .on_click(move |_, _, cx| target.update(cx, |s, _| s.github_check())) })
        .child(div().flex().flex_col().gap_2().children(rows))
        .when(empty, |box_| {
            box_.child(
                div()
                    .p_4()
                    .rounded(px(crate::theme::radius::LG))
                    .bg(rgb(theme.hover))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .text_size(px(12.))
                    .text_color(rgb(theme.mut_))
                    .child(tr!(
                        "Nenhum plugin encontrado. Adicione pastas com plugin.toml em ~/.config/flux/plugins/.",
                        "No plugins found. Add folders with plugin.toml in ~/.config/flux/plugins/."
                    )),
            )
        })
}
