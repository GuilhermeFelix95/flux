//! Cartão dos plugins oficiais em Configurações → Plugins.

use flux_protocol::{OfficialPlugin, tr, trf};
use gpui_kit::component::{button::Button, popover::Popover, switch::Switch};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::json;

use crate::{shell::Shell, state::Store, theme::Theme};

const AGENT_BROWSER_URL: &str = "https://github.com/vercel-labs/agent-browser";
const CHROME_URL: &str = "https://googlechromelabs.github.io/chrome-for-testing/";
const OBSCURA_URL: &str = "https://github.com/h4ckf0r0day/obscura";

fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    bg: u32,
    fg: u32,
    theme: Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(|| id.to_owned())
        .px(px(10.))
        .py(px(4.))
        .rounded(px(crate::theme::radius::MD))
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
        .text_color(rgb(theme.fg))
        .underline()
        .on_click(move |_, _, cx| cx.open_url(url))
        .child(label)
}

/// Motor, texto do cartão e espaço em disco (MB).
fn engines() -> [(&'static str, &'static str, &'static str, u32); 2] {
    [
        (
            "chrome",
            "Chromium",
            tr!(
                "Mostra a tela ao vivo · 132 MB",
                "Shows the live screen · 132 MB"
            ),
            294,
        ),
        (
            "obscura",
            "Obscura",
            tr!(
                "Leve, só em segundo plano · 69 MB",
                "Lightweight, background only · 69 MB"
            ),
            82,
        ),
    ]
}
/// agent-browser, comum aos dois motores (MB).
const BASE_DISK: u32 = 26;

fn call(store: &Entity<Store>, method: &'static str, id: &str, cx: &mut App) {
    let params = json!({"id": id});
    store.update(cx, |s, _| s.official_call(method, params));
}

/// Trazer cookies e favoritos de outro navegador e apagar o que foi guardado.
pub(crate) fn browser_data_card(store: &Entity<Store>, theme: Theme, cx: &App) -> Div {
    let state = &store.read(cx).browser_import;
    let busy = state.busy;
    let note = |text: String| {
        div()
            .text_size(px(11.5))
            .text_color(rgb(theme.mut_))
            .child(text)
    };
    let sources = state
        .data
        .sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let (store, id) = (store.clone(), source.id.clone());
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .child(format!("{} · {}", source.name, source.profile)),
                )
                .child(
                    div()
                        .id(("browser-import", index))
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(crate::theme::radius::MD))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(11.5))
                        .when(!busy, |b| {
                            b.cursor_pointer()
                                .hover(|b| b.bg(rgb(theme.hover)))
                                .on_click(move |_, _, cx| {
                                    store.update(cx, |s, cx| {
                                        s.import_browser(&id);
                                        cx.notify();
                                    });
                                })
                        })
                        .child(tr!("Importar", "Import")),
                )
        });
    let clear = store.clone();
    let confirm = state.confirm_clear;
    div()
        .debug_selector(|| "browser-data-card".into())
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(crate::theme::radius::LG))
        .border_1()
        .border_color(rgb(theme.line))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(tr!("Logins e favoritos do navegador", "Browser logins and bookmarks")),
        )
        .child(note(
            tr!(
                "Importa cookies, favoritos e senhas (senhas só de navegadores baseados no Chromium). Feche o navegador de origem antes.",
                "Imports cookies, bookmarks and passwords (passwords only from Chromium-based browsers). Close the source browser first."
            )
            .into(),
        ))
        .when(state.data.sources.is_empty(), |card| {
            card.child(note(
                tr!(
                    "Nenhum navegador encontrado neste computador.",
                    "No browser found on this computer."
                )
                .into(),
            ))
        })
        .children(sources)
        .children(state.status.clone().map(note))
        .child(
            div()
                .id("browser-clear")
                .text_size(px(11.5))
                .text_color(rgb(theme.bad))
                .when(!busy, |b| {
                    b.cursor_pointer().on_click(move |_, _, cx| {
                        clear.update(cx, |s, cx| {
                            s.clear_browser_logins();
                            cx.notify();
                        });
                    })
                })
                .child(if confirm {
                    tr!(
                        "Clique de novo para apagar logins e favoritos",
                        "Click again to delete logins and bookmarks"
                    )
                } else {
                    tr!("Apagar logins salvos", "Delete saved logins")
                }),
        )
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
    let engine_defs = engines();
    let has = |engine: &str| plugin.installed && plugin.engines.iter().any(|e| e == engine);
    let disk = BASE_DISK
        + engine_defs
            .iter()
            .filter(|(id, ..)| has(id))
            .map(|e| e.3)
            .sum::<u32>();
    let controls: AnyElement = if !plugin.supported {
        div()
            .text_size(px(11.5))
            .text_color(rgb(theme.mut_))
            .child(tr!(
                "Indisponível neste sistema",
                "Unavailable on this system"
            ))
            .into_any_element()
    } else if installing {
        button(
            "off-cancel",
            tr!("Cancelar", "Cancel"),
            theme.raise,
            theme.fg,
            theme,
        )
        .on_click(action("official.cancel"))
        .into_any_element()
    } else if !plugin.installed {
        let label = if plugin.error.is_some() {
            tr!("Tentar de novo", "Try again")
        } else {
            tr!("Baixar", "Download")
        };
        button("off-install", label, theme.acc, theme.pane, theme)
            .on_click({
                let (store, id) = (store.clone(), id.clone());
                move |_, _, cx| {
                    let params = json!({"id": id, "engine": choice});
                    store.update(cx, |s, _| s.official_call("official.install", params));
                }
            })
            .into_any_element()
    } else {
        let remove = if confirming_remove {
            let label = trf!("Apagar {} MB", "Delete {} MB", disk);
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
            button(
                "off-remove",
                tr!("Remover", "Remove"),
                theme.raise,
                theme.fg,
                theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.confirm_delete_plugin = Some(key.clone());
                cx.notify();
            }))
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(remove)
            .into_any_element()
    };

    let detail = match (&plugin.stage, plugin.installed) {
        (Some(stage), _) => match plugin.percent {
            Some(percent) => format!("{stage} {percent}%"),
            None => stage.clone(),
        },
        (None, true) if plugin.enabled => trf!(
            "v{} · Nada roda até alguém usar",
            "v{} · Nothing runs until someone uses it",
            plugin.version
        ),
        (None, true) => trf!(
            "v{} · Desativado: nada roda em segundo plano",
            "v{} · Disabled: nothing runs in the background",
            plugin.version
        ),
        (None, false) => String::new(),
    };

    let engines = engine_defs.iter().map(|&(engine, name, about, _)| {
        let installed = has(engine);
        let selected = !plugin.installed && choice == engine;
        let pick = {
            let store = store.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                store.update(cx, |s, cx| {
                    s.engine_choice = engine;
                    cx.notify();
                });
            }
        };
        let trailing = if installed {
            let store = store.clone();
            let key = if engine == "chrome" {
                "toggle-chrome"
            } else {
                "toggle-obscura"
            };
            Some(
                Switch::new(key)
                    .checked(plugin.active(engine))
                    .color(rgb(theme.acc))
                    .accessibility_label(name)
                    .on_change(move |enabled, _, cx| {
                        let params =
                            json!({"id": "browser", "engine": engine, "enabled": *enabled});
                        store.update(cx, |s, _| s.official_call("official.enable", params));
                    })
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
                button(key, tr!("Baixar", "Download"), theme.raise, theme.fg, theme)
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
            .rounded(px(crate::theme::radius::MD))
            .border_1()
            .border_color(rgb(if selected { theme.acc } else { theme.line }))
            .when(!plugin.installed, |row| row.cursor_pointer().on_click(pick))
            .children((!plugin.installed).then(|| {
                div()
                    .size(px(12.))
                    .flex_none()
                    .rounded_full()
                    .border_color(rgb(if selected { theme.fg } else { theme.mut_ }))
                    .map(|dot| {
                        if selected {
                            dot.border_4()
                        } else {
                            dot.border_1()
                        }
                    })
            }))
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
        .children(
            plugin
                .supported
                .then(|| div().flex().flex_col().gap_1().children(engines)),
        )
        .when(plugin.installed, |card| {
            let both = plugin.active("chrome") && plugin.active("obscura");
            let default = plugin.default_engine().unwrap_or(&plugin.engine);
            let label = if default == "chrome" {
                "Chromium"
            } else {
                "Obscura"
            };
            let store = store.clone();
            card.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(tr!(
                        "Padrão para @flux-browser",
                        "Default for @flux-browser"
                    ))
                    .child(if both {
                        Popover::new("browser-default-menu")
                            .trigger(Button::new("browser-default").label(format!("{label} ▾")))
                            .content(move |_, _, cx| {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .children(engine_defs.iter().map(|&(engine, name, ..)| {
                                        let store = store.clone();
                                        button(engine, name, theme.raise, theme.fg, theme).on_click(
                                            cx.listener(move |menu, _, window, cx| {
                                                store.update(cx, |s, _| {
                                                    s.official_call(
                                                        "official.engine",
                                                        json!({"id":"browser","engine":engine}),
                                                    )
                                                });
                                                menu.dismiss(window, cx);
                                            }),
                                        )
                                    }))
                            })
                            .into_any_element()
                    } else {
                        div()
                            .text_color(rgb(theme.mut_))
                            .child(label)
                            .into_any_element()
                    }),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.mut_))
                    .child(tr!(
                        "Ao desativar um motor, o Flux encerra as tarefas e sessões dele.",
                        "Disabling an engine makes Flux stop its tasks and sessions."
                    )),
            )
        })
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
                        .bg(rgb(theme.fg))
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
                .child(tr!("Usa", "Uses"))
                .child(link("cred-ab", "agent-browser", AGENT_BROWSER_URL, theme))
                .child("(Vercel Labs, Apache-2.0),")
                .child(link(
                    "cred-chrome",
                    "Chrome headless shell",
                    CHROME_URL,
                    theme,
                ))
                .child(tr!("(Google, BSD) e", "(Google, BSD) and"))
                .child(link("cred-obscura", "Obscura", OBSCURA_URL, theme))
                .child("(Apache-2.0)"),
        )
}
