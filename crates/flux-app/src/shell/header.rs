//! Cabeçalho do palco: onde você está e as ações da janela.

use super::*;
use crate::blocks::diff_card::diff_pill_view;
use crate::theme::Theme;
use crate::theme::{radius, size};
use flux_protocol::tr;

impl Shell {
    pub(super) fn header(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let diff_pill = self.diff_pill(cx);
        let on_stage = !self.settings_open && !self.assistant_open;
        let bot_title = (self.assistant_open && !self.settings_open).then(|| self.bots_header(cx));
        let store = self.store.read(cx);

        let pane_count = store.pane_count;
        let plugin_status_items: Vec<_> =
            store.plugin_status_items.iter().take(6).cloned().collect();

        let new_tab = icon_button(
            "new-tab",
            theme,
            "plus",
            tr!("Nova aba (Chat ou CLI)", "New tab (Chat or CLI)"),
        )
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
        }));

        let tabbar_grip = div()
            .id("drag-tabbar-region")
            .debug_selector(|| "drag-tabbar-region".to_owned())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .px(px(4.))
            .h(px(24.))
            .rounded(px(radius::SM))
            .opacity(0.)
            .cursor_grab()
            .hover(|b| b.opacity(1.0).bg(rgb(theme.hover)))
            .tooltip(|window, cx| {
                Tooltip::new(tr!(
                    "Arraste para mover a barra de abas (topo ↔ base)",
                    "Drag to move the tab bar (top ↔ bottom)"
                ))
                .build(window, cx)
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
                .children(diff_pill)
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
            .h(px(size::HEADER))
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
            // As conversas ficam na barra lateral; aqui só o botão de criar.
            .child(match bot_title {
                Some(bot) => bot.into_any_element(),
                None => new_tab.into_any_element(),
            })
            // O espaço livre arrasta a janela; o mínimo vale mesmo em janela estreita.
            .child(
                div()
                    .id("tabbar-drag-gap")
                    .debug_selector(|| "tabbar-drag-gap".to_owned())
                    .flex_1()
                    .min_w(px(32.))
                    .h_full(),
            )
            .children(diff_pill.map(|pill| {
                div()
                    .flex_none()
                    .mr(px(4.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(pill)
            }))
            .children(plugin_status_items.into_iter().map(|item| {
                let dot_color = match item.tone.as_str() {
                    "info" => theme.info,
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
            .children(on_stage.then(|| {
                icon_button(
                    "split",
                    theme,
                    "split",
                    tr!(
                        "Dividir painéis (1–4)  Ctrl+Shift+D",
                        "Split panes (1–4)  Ctrl+Shift+D"
                    ),
                )
                .when(pane_count > 1, |button| button.bg(rgb(theme.raise)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| split.update(cx, |s, cx| s.toggle_split(cx)))
            }))
            // Aberto, o botão do painel e os da janela vão para o cabeçalho dele.
            .children(
                (on_stage && !self.right_panel_visible_on_top(cx))
                    .then(|| self.side_toggle(false, cx)),
            )
            .children(
                (!self.controls_in_panel(cx) && !self.controls_in_dock)
                    .then(|| window_controls(theme, client_decorations, cx))
                    .flatten(),
            )
            .into_any_element()
    }

    /// Alterações do Git minimizadas: a pílula da conversa em foco.
    fn diff_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.settings_open || self.assistant_open || !self.diff_card_minimized(cx) {
            return None;
        }
        let store = self.store.read(cx);
        let focused = store.focused.as_ref()?;
        if !store.threads.iter().any(|t| &t.id == focused) {
            return None;
        }
        let pending = store.ui_privileged && store.git_panel().is_some_and(|p| p.pending());
        if store.ws_status.changes.is_empty() && !pending {
            return None;
        }
        let (status, rows) = (store.ws_status.clone(), store.ws_diff_rows.clone());
        Some(diff_pill_view(
            &status,
            &rows,
            self.diff_card_anim,
            self.theme,
            cx,
        ))
    }

    /// O mesmo botão abre e fecha o painel direito.
    pub(super) fn side_toggle(&self, open: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = self.theme;
        icon_button(
            "review-toggle",
            theme,
            "side-right",
            tr!("Painel direito  Ctrl+B", "Right panel  Ctrl+B"),
        )
        .when(open, |button| button.bg(rgb(theme.raise)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, _, cx| this.toggle_review(cx)))
    }

    /// Com o painel encostado à direita, o canto da janela é o cabeçalho dele.
    pub(super) fn controls_in_panel(&self, cx: &App) -> bool {
        self.review_place == ReviewPlace::Right && self.right_panel_visible_on_top(cx)
    }
}

/// Minimizar, maximizar e fechar, quando o Flux desenha a moldura da janela.
pub(super) fn window_controls(
    theme: Theme,
    client_decorations: bool,
    cx: &mut Context<Shell>,
) -> Option<Div> {
    client_decorations.then(|| {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .child(
                icon_button("minimize", theme, "minus", tr!("Minimizar", "Minimize"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, window, _| window.minimize_window()),
            )
            .child(
                icon_button("maximize", theme, "square", tr!("Maximizar", "Maximize"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, window, _| window.zoom_window()),
            )
            .child(
                icon_button("quit", theme, "x", tr!("Fechar janela", "Close window"))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.request_close_window(window, cx);
                    })),
            )
    })
}
