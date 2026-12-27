//! Página de configurações: aparência (Sistema / Escuro / Claro) e CLIs / múltiplas contas.

use flux_protocol::Provider;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::chat::{provider_display, provider_icon, provider_icon_for, provider_label},
    components::{icon, icon_button},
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
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Div {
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
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_account(window, cx);
                        }))
                        .child("Adicionar e autenticar"),
                ),
        );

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
                            this.settings_open = false;
                            cx.notify();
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
                                .child(div().pt_2().child(add_form)),
                        ),
                ),
        )
}
