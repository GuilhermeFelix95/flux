//! Página de configurações: aparência (Sistema / Escuro / Claro) e CLIs / múltiplas contas.

use std::time::Duration;

use flux_protocol::Provider;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::{
        chat::{provider_display, provider_icon, provider_icon_for, provider_label},
        terminal::terminal,
    },
    components::{icon, icon_button},
    keys,
    shell::{Shell, ThemePref},
    state::Store,
    theme::Theme,
};

#[allow(clippy::too_many_arguments)]
pub fn settings_view(
    providers: &[Provider],
    theme_pref: ThemePref,
    account_base: &str,
    account_input: &Entity<InputState>,
    login_terminal: Option<&str>,
    settings_anim: u64,
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let appearance_opts = [
        (ThemePref::System, "Sistema", "Acompanha o tema do SO"),
        (ThemePref::Dark, "Escuro", "AMOLED preto puro"),
        (ThemePref::Light, "Claro", "Branco gelo"),
    ];
    let theme_cards: Vec<_> = appearance_opts
        .into_iter()
        .map(|(pref, title, desc)| {
            let active = theme_pref == pref;
            div()
                .id(SharedString::from(format!("pref-{title}")))
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(2.))
                .p_3()
                .rounded(px(10.))
                .cursor_pointer()
                .bg(rgb(if active { theme.raise } else { theme.hover }))
                .border_1()
                .border_color(rgb(if active { theme.acc } else { theme.line }))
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

    let provider_rows: Vec<_> = providers
        .iter()
        .map(|p| {
            let name = provider_display(p);
            let ico = provider_icon_for(p);
            let status = if p.available {
                if p.custom_account {
                    "Conta adicional"
                } else {
                    "Instalada"
                }
            } else {
                "Não encontrada"
            };
            let remove_btn = p.custom_account.then(|| {
                let id = p.id.clone();
                let target = store.clone();
                icon_button(
                    SharedString::from(format!("rm-acc-{}", p.id)),
                    theme,
                    "x",
                    "Remover conta",
                )
                .on_click(move |_, _, cx| target.update(cx, |s, _| s.remove_account(&id)))
            });

            div()
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py(px(9.))
                .rounded(px(9.))
                .bg(rgb(theme.hover))
                .border_1()
                .border_color(rgb(theme.line))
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
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(if p.available { theme.ok } else { theme.mut_ }))
                        .child(status),
                )
                .children(remove_btn)
        })
        .collect();

    let base_choices: Vec<_> = ["claude", "codex", "antigravity", "opencode", "pi"]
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
                .rounded(px(7.))
                .cursor_pointer()
                .text_size(px(12.))
                .bg(rgb(if selected { theme.raise } else { theme.pane }))
                .border_1()
                .border_color(rgb(if selected { theme.acc } else { theme.line }))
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
        .rounded(px(10.))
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
                        .child("Adicionar outra conta"),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(theme.mut_))
                        .child(
                            "Cria um perfil isolado para a CLI escolhida e abre o terminal para fazer login.",
                        ),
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
                        .rounded(px(8.))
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
                        .rounded(px(8.))
                        .bg(rgb(theme.acc))
                        .text_color(rgb(0x000000))
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.5))
                        .cursor_pointer()
                        .active(|b| b.opacity(0.8))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_account(window, cx);
                        }))
                        .child("Adicionar"),
                ),
        );

    let embedded_login = login_terminal.map(|term_id| {
        let tid = term_id.to_owned();
        let paste_id = tid.clone();
        let paste_store = store.clone();
        let done_store = store.clone();
        div()
            .flex()
            .flex_col()
            .w_full()
            .h(px(240.))
            .rounded(px(10.))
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
                            .child("Autenticação da conta (clique aqui para digitar ou colar o código)"),
                    )
                    .child(
                        div()
                            .id("login-paste")
                            .px_2()
                            .py(px(3.))
                            .rounded(px(6.))
                            .bg(rgb(theme.raise))
                            .text_size(px(11.5))
                            .cursor_pointer()
                            .hover(|b| b.bg(rgb(theme.hover)))
                            .active(|b| b.opacity(0.75))
                            .on_click(move |_, _, cx| {
                                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text())
                                {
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
                            .child("Colar código"),
                    )
                    .child(
                        div()
                            .id("login-done")
                            .px_2()
                            .py(px(3.))
                            .rounded(px(6.))
                            .bg(rgb(theme.acc))
                            .text_color(rgb(0x000000))
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(11.5))
                            .cursor_pointer()
                            .active(|b| b.opacity(0.8))
                            .on_click(move |_, _, cx| {
                                done_store.update(cx, |s, cx| s.close_login_terminal(cx));
                            })
                            .child("Concluir"),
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
                Animation::new(Duration::from_millis(240)).with_easing(ease_out_quint()),
                |el, delta| el.opacity(delta).h(px(180. + 60. * delta)),
            )
    });

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(theme.line))
        .bg(rgb(theme.pane))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .h(px(44.))
                .px_4()
                .border_b_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Configurações"),
                )
                .child(
                    icon_button("close-settings", theme, "x", "Fechar configurações").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.close_settings(cx);
                        }),
                    ),
                ),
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
                        .max_w(px(660.))
                        .mx_auto()
                        .gap_6()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(theme.mut_))
                                        .child("Aparência"),
                                )
                                .child(div().flex().gap_2().children(theme_cards)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(theme.mut_))
                                        .child("CLIs e Contas"),
                                )
                                .child(div().flex().flex_col().gap(px(6.)).children(provider_rows))
                                .child(div().pt_2().child(add_form))
                                .children(embedded_login),
                        ),
                ),
        )
        .with_animation(
            SharedString::from(format!("settings-view-{settings_anim}")),
            Animation::new(Duration::from_millis(200)).with_easing(ease_out_quint()),
            |el, delta| el.opacity(delta).mt(px(8. * (1. - delta))),
        )
        .into_any_element()
}
