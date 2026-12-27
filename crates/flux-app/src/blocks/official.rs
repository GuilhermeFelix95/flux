//! Cartão dos plugins oficiais em Configurações → Plugins.

use flux_protocol::OfficialPlugin;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::json;

use crate::{shell::Shell, state::Store, theme::Theme};

const AGENT_BROWSER_URL: &str = "https://github.com/vercel-labs/agent-browser";
const CHROME_URL: &str = "https://googlechromelabs.github.io/chrome-for-testing/";
const OBSCURA_URL: &str = "https://github.com/h4ckf0r0day/obscura";

fn button(id: &'static str, label: impl Into<SharedString>, bg: u32, fg: u32, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(|| id.to_owned())
        .px(px(10.))
        .py(px(4.))
        .rounded(px(7.))
        .border_1()
        .border_color(rgb(theme.line))
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .active(|b| b.opacity(0.75))
        .child(label.into())
}

fn link(id: &'static str, label: &'static str, url: &'static str, theme: Theme) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .text_color(rgb(theme.acc))
        .on_click(move |_, _, cx| cx.open_url(url))
        .child(label)
}

/// Motor, texto do cartão e espaço em disco (MB).
const ENGINES: [(&str, &str, &str, u32); 2] = [
    ("chrome", "Chrome", "Mostra a tela ao vivo · 132 MB", 294),
    ("obscura", "Obscura", "Leve, só em segundo plano · 69 MB", 82),
];
/// agent-browser, comum aos dois motores (MB).
const BASE_DISK: u32 = 26;

fn call(store: &Entity<Store>, method: &'static str, id: &str, cx: &mut App) {
    let params = json!({"id": id});
    store.update(cx, |s, _| s.official_call(method, params));
}

pub(crate) fn official_card(
    plugin: &OfficialPlugin,
    confirming_remove: bool,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
    let id = plugin.id.clone();
    let action = |method: &'static str| {
        let (store, id) = (store.clone(), id.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| call(&store, method, &id, cx)
    };
    let installing = plugin.stage.is_some();
    let choice = store.read(cx).engine_choice;
    let has = |engine: &str| plugin.installed && plugin.engines.iter().any(|e| e == engine);
    let disk = BASE_DISK
        + ENGINES
            .iter()
            .filter(|(id, ..)| has(id))
            .map(|e| e.3)
            .sum::<u32>();
    let controls: AnyElement = if !plugin.supported {
        div()
            .text_size(px(11.5))
            .text_color(rgb(theme.mut_))
            .child("Indisponível neste sistema")
            .into_any_element()
    } else if installing {
        button("off-cancel", "Cancelar", theme.raise, theme.fg, theme)
            .on_click(action("official.cancel"))
            .into_any_element()
    } else if !plugin.installed {
        let label = if plugin.error.is_some() {
            "Tentar de novo"
        } else {
            "Baixar"
        };
        button("off-install", label, theme.acc, 0x000000, theme)
            .on_click({
                let (store, id) = (store.clone(), id.clone());
                move |_, _, cx| {
                    let params = json!({"id": id, "engine": choice});
                    store.update(cx, |s, _| s.official_call("official.install", params));
                }
            })
            .into_any_element()
    } else {
        let (store, id) = (store.clone(), id.clone());
        let toggle = Switch::new("off-toggle")
            .checked(plugin.enabled)
            .color(rgb(theme.acc))
            .accessibility_label("Navegador")
            .on_change(move |enabled, _, cx| {
                let params = json!({"id": id, "enabled": *enabled});
                store.update(cx, |s, _| s.official_call("official.enable", params));
            });
        let remove = if confirming_remove {
            let label = format!("Apagar {disk} MB");
            button("off-remove-ok", label, theme.bad, 0xffffff, theme).on_click({
                let remove = action("official.remove");
                cx.listener(move |this, event, window, cx| {
                    this.confirm_delete_plugin = None;
                    remove(event, window, cx);
                    cx.notify();
                })
            })
        } else {
            let key = format!("official:{}", plugin.id);
            button("off-remove", "Remover", theme.raise, theme.fg, theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.confirm_delete_plugin = Some(key.clone());
                    cx.notify();
                },
            ))
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(remove)
            .child(toggle)
            .into_any_element()
    };

    let detail = match (&plugin.stage, plugin.installed) {
        (Some(stage), _) => match plugin.percent {
            Some(percent) => format!("{stage} {percent}%"),
            None => stage.clone(),
        },
        (None, true) if plugin.enabled => {
            format!("v{} · Nada roda até alguém usar", plugin.version)
        }
        (None, true) => format!(
            "v{} · Desativado: nada roda em segundo plano",
            plugin.version
        ),
        (None, false) => String::new(),
    };

    let engines = ENGINES.map(|(engine, name, about, _)| {
        let installed = has(engine);
        let selected = if plugin.installed {
            plugin.engine == engine
        } else {
            choice == engine
        };
        let pick = {
            let (store, id) = (store.clone(), id.clone());
            let installed_plugin = plugin.installed;
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                store.update(cx, |s, cx| {
                    if installed {
                        let params = json!({"id": id, "engine": engine});
                        s.official_call("official.engine", params);
                    } else if !installed_plugin {
                        s.engine_choice = engine;
                        cx.notify();
                    }
                });
            }
        };
        let trailing = if installed {
            Some(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.mut_))
                    .child("Instalado")
                    .into_any_element(),
            )
        } else if plugin.installed && !installing {
            let (store, id) = (store.clone(), id.clone());
            let key = if engine == "chrome" {
                "off-get-chrome"
            } else {
                "off-get-obscura"
            };
            Some(
                button(key, "Baixar", theme.raise, theme.fg, theme)
                    .on_click(move |_, _, cx| {
                        let params = json!({"id": id, "engine": engine});
                        store.update(cx, |s, _| s.official_call("official.install", params));
                    })
                    .into_any_element(),
            )
        } else {
            None
        };
        let row_id = if engine == "chrome" {
            "off-engine-chrome"
        } else {
            "off-engine-obscura"
        };
        div()
            .id(row_id)
            .debug_selector(|| row_id.to_owned())
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(if selected { theme.acc } else { theme.line }))
            .cursor_pointer()
            .on_click(pick)
            .child(
                div()
                    .size(px(12.))
                    .flex_none()
                    .rounded_full()
                    .border_color(rgb(if selected { theme.acc } else { theme.mut_ }))
                    .map(|dot| {
                        if selected {
                            dot.border_4()
                        } else {
                            dot.border_1()
                        }
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.mut_))
                            .child(about),
                    ),
            )
            .children(trailing)
    });

    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p_3()
        .rounded(px(10.))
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
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(plugin.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(theme.mut_))
                                .child(plugin.description.clone()),
                        ),
                )
                .child(controls),
        )
        .children(plugin.supported.then(|| div().flex().flex_col().gap_1().children(engines)))
        .children((!detail.is_empty()).then(|| {
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .child(detail)
        }))
        .children(plugin.percent.filter(|_| installing).map(|percent| {
            div()
                .h(px(4.))
                .w_full()
                .rounded_full()
                .bg(rgb(theme.raise))
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(rgb(theme.acc))
                        .w(relative(f32::from(percent) / 100.)),
                )
        }))
        .children(plugin.error.clone().map(|error| {
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.bad))
                .child(error)
        }))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .pt(px(8.))
                .border_t_1()
                .border_color(rgb(theme.line))
                .text_size(px(11.))
                .text_color(rgb(theme.mut_))
                .child("Usa")
                .child(link("cred-ab", "agent-browser", AGENT_BROWSER_URL, theme))
                .child("(Vercel Labs, Apache-2.0),")
                .child(link("cred-chrome", "Chrome headless shell", CHROME_URL, theme))
                .child("(Google, BSD) e")
                .child(link("cred-obscura", "Obscura", OBSCURA_URL, theme))
                .child("(Apache-2.0)"),
        )
}
