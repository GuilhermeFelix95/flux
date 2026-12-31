//! Painel único do Flux Bot: moldura, abas e os controles discretos que as abas usam.

use flux_protocol::tr;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{shell::Shell, theme::Theme, theme::radius};

/// Grupo de opções lado a lado: a marcada ganha preenchimento, as outras só texto.
pub fn segmented(theme: Theme, options: Vec<Stateful<Div>>) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(radius::LG))
        .bg(rgb(theme.bg))
        .children(options)
}

pub fn segment(
    theme: Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .h(px(26.))
        .px_2()
        .rounded(px(radius::MD))
        .text_size(px(12.))
        .truncate()
        .cursor_pointer()
        .text_color(rgb(if on { theme.fg } else { theme.mut_ }))
        .when(on, |d| {
            d.bg(rgb(theme.raise)).font_weight(FontWeight::MEDIUM)
        })
        .when(!on, |d| d.hover(|d| d.text_color(rgb(theme.fg))))
        .child(label.into())
}

/// Ação escrita, sem moldura.
pub fn quiet(
    theme: Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    color: u32,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px_2()
        .py_1()
        .rounded(px(radius::MD))
        .text_size(px(11.5))
        .text_color(rgb(color))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(theme.hover)))
        .child(label.into())
}

/// Moldura flutuante sob o botão de ajustes do cabeçalho.
pub fn frame(
    theme: Theme,
    vault_tab: bool,
    body: AnyElement,
    footer: Option<AnyElement>,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let tabs = vec![
        segment(theme, "panel-memory", tr!("Memória", "Memory"), !vault_tab)
            .debug_selector(|| "panel-memory".into())
            .on_click(cx.listener(|this, _, window, cx| this.show_memory_tab(window, cx))),
        segment(theme, "panel-vault", tr!("Cofre", "Vault"), vault_tab)
            .debug_selector(|| "panel-vault".into())
            .on_click(cx.listener(|this, _, _, cx| this.show_vault_tab(cx))),
    ];
    div()
        .id("flux-panel")
        .debug_selector(|| "flux-panel".into())
        .occlude()
        .absolute()
        .top(px(8.))
        .right(px(12.))
        .w(px(360.))
        .max_w(relative(0.94))
        .max_h(relative(0.9))
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .rounded(px(radius::XL))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.line))
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(segmented(theme, tabs))
        .child(body)
        .children(footer)
        .into_any_element()
}
