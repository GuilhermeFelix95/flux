//! Slots substituíveis (`sidebar`, `tabbar`, `header`), drag-and-drop de regiões e kill-switch.

use flux_protocol::{PluginState, SlotKind, tr};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::Shell;
use crate::{
    blocks::{plugin_ui::plugin_slot_view, settings::SettingsSection},
    components::icon_button,
    motion,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SidebarSide {
    Left,
    Right,
}

impl SidebarSide {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    pub(super) fn parse(s: Option<&str>) -> Self {
        match s {
            Some("right") => Self::Right,
            _ => Self::Left,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TabbarEdge {
    Top,
    Bottom,
}

impl TabbarEdge {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    pub(super) fn parse(s: Option<&str>) -> Self {
        match s {
            Some("bottom") => Self::Bottom,
            _ => Self::Top,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReviewPlace {
    Right,
    Left,
    Bottom,
}

impl ReviewPlace {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Right => "right",
            Self::Left => "left",
            Self::Bottom => "bottom",
        }
    }

    pub(super) fn parse(s: Option<&str>) -> Self {
        match s {
            Some("left") => Self::Left,
            Some("bottom") => Self::Bottom,
            _ => Self::Right,
        }
    }

    pub(super) fn dock_place(self) -> crate::state::dock::Place {
        match self {
            Self::Left => crate::state::dock::Place::Left,
            Self::Right => crate::state::dock::Place::Right,
            Self::Bottom => crate::state::dock::Place::Bottom,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) enum PaneDrag {
    SwapPane {
        from_idx: usize,
        start: (f32, f32),
        active: bool,
        hover_idx: Option<usize>,
    },
    TabToPane {
        tab_id: String,
        start: (f32, f32),
        active: bool,
        hover_idx: Option<usize>,
    },
    Review {
        start: (f32, f32),
        active: bool,
        target: Option<ReviewPlace>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RegionDrag {
    Sidebar,
    Tabbar,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RegionTarget {
    Left,
    Right,
    Top,
    Bottom,
}

impl Shell {
    /// Escolhe o plugin para um slot (`None` restaura `Padrão (Flux)`).
    pub(crate) fn set_slot(&mut self, slot: SlotKind, key: Option<String>, cx: &mut Context<Self>) {
        match key {
            Some(k) => {
                self.prefs.slots.insert(slot.as_str().into(), k);
            }
            None => {
                self.prefs.slots.remove(slot.as_str());
                self.store.update(cx, |s, _| {
                    s.slot_roots.remove(&slot);
                });
            }
        }
        self.prefs.save();
        self.sync_slots_to_daemon(cx);
        cx.notify();
    }

    /// Kill-switch (`Ctrl+Alt+Shift+R`): desativa apenas plugins de slot e restaura a UI nativa.
    pub(super) fn trigger_kill_switch(&mut self, cx: &mut Context<Self>) {
        self.prefs.slots.clear();
        self.prefs.save();
        self.kill_switch_toast = true;
        self.store.update(cx, |s, cx| s.disable_slot_plugins(cx));
        cx.notify();
    }

    /// Envia o snapshot ao vivo do app para os plugins de slot ativos (se houver algum).
    pub(super) fn sync_slots_to_daemon(&self, cx: &mut Context<Self>) {
        if self.prefs.slots.is_empty() {
            return;
        }
        let slots = self.prefs.slots.clone();
        let review_open = self.review_open;
        let collapsed = self.collapsed;
        let side = self.sidebar_side.as_str();
        let edge = self.tabbar_edge.as_str();
        self.store.update(cx, |s, _| {
            s.sync_slot_state(&slots, review_open, collapsed, side, edge);
        });
    }

    /// Retorna o elemento `UiNode` renderizado para um slot ativo, ou `None` para fallback nativo.
    pub(super) fn active_slot_view(&self, slot: SlotKind, cx: &App) -> Option<AnyElement> {
        let key = self.prefs.slots.get(slot.as_str())?;
        let (plugin_id, slot_id) = key.split_once('/')?;
        let store = self.store.read(cx);
        let active_plugin = store.plugins.iter().any(|p| {
            p.id == plugin_id
                && p.state != PluginState::Disabled
                && p.state != PluginState::Crashed
                && p.slots.iter().any(|s| s.id == slot_id && s.slot == slot)
        });
        if !active_plugin {
            return None;
        }
        let (owner, root) = store.slot_roots.get(&slot)?;
        if owner != plugin_id {
            return None;
        }
        Some(plugin_slot_view(
            plugin_id,
            slot,
            root,
            &self.plugin_inputs,
            &self.store,
            self.theme,
        ))
    }

    /// Executa ações nativas `app/action` enfileiradas por plugins de slot.
    pub(super) fn drain_plugin_app_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let actions: Vec<(String, Value)> = self
            .store
            .update(cx, |s, _| std::mem::take(&mut s.pending_app_actions));
        for (action, payload) in actions {
            match action.as_str() {
                "workspace.select" => {
                    let id = payload["workspace_id"].as_str().map(str::to_owned);
                    let review_open = self.review_open;
                    self.close_settings(cx);
                    self.store.update(cx, |s, cx| {
                        s.select_workspace(id, cx);
                        if review_open {
                            s.refresh_review();
                        }
                    });
                }
                "workspace.new" => {
                    if let Some(pid) = payload["project_id"].as_str() {
                        self.open_worktree_modal(pid.to_owned(), window, cx);
                    }
                }
                "tab.select" => {
                    if let Some(id) = payload["tab_id"].as_str() {
                        self.close_settings(cx);
                        self.store.update(cx, |s, cx| s.select_tab(id, cx));
                    }
                }
                "tab.close" => {
                    if let Some(id) = payload["tab_id"].as_str() {
                        self.close_tab(id.to_owned(), window, cx);
                    }
                }
                "tab.new" => {
                    self.close_settings(cx);
                    if payload["kind"].as_str() == Some("terminal") {
                        self.store.update(cx, |s, _| s.new_terminal());
                    } else {
                        self.store.update(cx, |s, _| s.new_default_thread());
                    }
                }
                "pane.split" => {
                    self.close_settings(cx);
                    self.store.update(cx, |s, cx| s.toggle_split(cx));
                }
                "review.toggle" => self.toggle_review(cx),
                "sidebar.toggle" => {
                    self.collapsed = !self.collapsed;
                    self.sidebar_anim += 1;
                    self.persist_prefs(cx);
                }
                "settings.open" => {
                    if self.settings_open {
                        self.close_settings(cx);
                    } else {
                        self.open_settings(cx);
                    }
                }
                "palette.open" => self.toggle_palette(window, cx),
                "window.minimize" => window.minimize_window(),
                "window.maximize" => window.zoom_window(),
                "window.close" => self.request_close_window(window, cx),
                _ => {}
            }
        }
    }

    /// Overlay visual com drop-zones durante o arraste da sidebar, tabbar ou Review.
    pub(super) fn region_drop_zones(&self) -> Option<AnyElement> {
        let theme = self.theme;
        let zone = |label: &'static str, active: bool| {
            let bg = if active {
                rgba((theme.acc << 8) | 0x38)
            } else {
                rgba((theme.acc << 8) | 0x18)
            };
            div()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(crate::theme::radius::LG))
                .border_2()
                .border_color(rgb(theme.acc))
                .bg(bg)
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.fg))
                .child(label)
        };
        if let Some(PaneDrag::Review {
            active: true,
            target,
            ..
        }) = self.pane_drag
        {
            let overlay = div()
                .absolute()
                .inset_0()
                .p_3()
                .flex()
                .flex_col()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .justify_between()
                        .child(
                            zone(
                                tr!("Mover Arquivos para Esquerda", "Move Files to Left"),
                                target == Some(ReviewPlace::Left),
                            )
                            .w(px(220.))
                            .h_full(),
                        )
                        .child(
                            zone(
                                tr!("Mover Arquivos para Direita", "Move Files to Right"),
                                target == Some(ReviewPlace::Right),
                            )
                            .w(px(220.))
                            .h_full(),
                        ),
                )
                .child(
                    zone(
                        tr!("Mover Arquivos para Baixo", "Move Files Down"),
                        target == Some(ReviewPlace::Bottom),
                    )
                    .w_full()
                    .h(px(96.)),
                );
            return Some(overlay.into_any_element());
        }
        let (drag, target) = self.region_drag?;
        let overlay = match drag {
            RegionDrag::Sidebar => div()
                .absolute()
                .inset_0()
                .p_3()
                .flex()
                .justify_between()
                .child(
                    zone(
                        tr!("Soltar Sidebar à esquerda", "Drop Sidebar on left"),
                        target == Some(RegionTarget::Left),
                    )
                    .w(px(190.))
                    .h_full(),
                )
                .child(
                    zone(
                        tr!("Soltar Sidebar à direita", "Drop Sidebar on right"),
                        target == Some(RegionTarget::Right),
                    )
                    .w(px(190.))
                    .h_full(),
                ),
            RegionDrag::Tabbar => div()
                .absolute()
                .inset_0()
                .p_3()
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    zone(
                        tr!("Soltar Barra de abas no topo", "Drop Tab bar at top"),
                        target == Some(RegionTarget::Top),
                    )
                    .w_full()
                    .h(px(48.)),
                )
                .child(
                    zone(
                        tr!("Soltar Barra de abas na base", "Drop Tab bar at bottom"),
                        target == Some(RegionTarget::Bottom),
                    )
                    .w_full()
                    .h(px(48.)),
                ),
        };
        Some(overlay.into_any_element())
    }

    /// Toast discreto exibido após o kill-switch `Ctrl+Alt+Shift+R`.
    pub(super) fn kill_switch_toast_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.kill_switch_toast {
            return None;
        }
        let theme = self.theme;
        Some(
            div()
                .absolute()
                .bottom(px(16.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("kill-switch-toast")
                        .occlude()
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded(px(crate::theme::radius::LG))
                        .bg(rgb(theme.pane))
                        .border_1()
                        .border_color(rgb(theme.bad))
                        .shadow_lg()
                        .text_size(px(12.))
                        .child(tr!(
                            "Slots restaurados para Padrão (Flux). Plugins de slot desativados.",
                            "Slots restored to Default (Flux). Slot plugins disabled."
                        ))
                        .child(
                            div()
                                .id("kill-switch-open-plugins")
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(crate::theme::radius::MD))
                                .bg(rgb(theme.hover))
                                .border_1()
                                .border_color(rgb(theme.line))
                                .text_size(px(11.5))
                                .text_color(rgb(theme.acc))
                                .cursor_pointer()
                                .hover(|b| b.bg(rgb(theme.raise)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.kill_switch_toast = false;
                                    this.settings_section = SettingsSection::Plugins;
                                    this.open_settings(cx);
                                }))
                                .child(tr!("Configurações → Plugins", "Settings → Plugins")),
                        )
                        .child(
                            icon_button("kill-switch-dismiss", theme, "x", tr!("Fechar", "Close"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.kill_switch_toast = false;
                                    cx.notify();
                                })),
                        )
                        .with_animation(
                            "kill-switch-toast-anim",
                            motion::anim(motion::OVERLAY_MS),
                            |el, delta| el.mb(px(10.0 * (1.0 - delta))).opacity(delta),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Toasts de notificações `notify/push` no canto inferior direito (máx. 3).
    pub(super) fn plugin_toasts_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let toasts = self.store.read(cx).plugin_toasts.clone();
        if toasts.is_empty() {
            return None;
        }
        let theme = self.theme;
        let store = self.store.clone();
        let cards = toasts.into_iter().map(|(n, _)| {
            let border = match n.level.as_str() {
                "success" => theme.ok,
                "warn" => theme.warn,
                "error" => theme.bad,
                _ => theme.acc,
            };
            let id = n.id.clone();
            let dismiss_store = store.clone();
            div()
                .id(SharedString::from(format!("ptst-{}", n.id)))
                .occlude()
                .flex()
                .items_start()
                .gap(px(8.))
                .p(px(10.))
                .rounded(px(crate::theme::radius::LG))
                .bg(rgb(theme.pane))
                .border_1()
                .border_color(rgb(theme.line))
                .border_l_2()
                .border_color(rgb(border))
                .shadow_lg()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.fg))
                                .child(n.title),
                        )
                        .children(n.body.map(|body| {
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme.mut_))
                                .child(body)
                        })),
                )
                .child(
                    icon_button(
                        SharedString::from(format!("ptst-x-{}", n.id)),
                        theme,
                        "x",
                        tr!("Dispensar notificação", "Dismiss notification"),
                    )
                    .on_click(move |_, _, cx| {
                        dismiss_store.update(cx, |s, cx| s.dismiss_toast(&id, cx));
                    }),
                )
                .with_animation(
                    SharedString::from(format!("toast-{}", n.id)),
                    motion::anim(motion::OVERLAY_MS),
                    |el, delta| el.mb(px(10.0 * (1.0 - delta))).opacity(delta),
                )
        });
        Some(
            div()
                .absolute()
                .bottom(px(16.))
                .right(px(16.))
                .w(px(320.))
                .flex()
                .flex_col()
                .gap_2()
                .children(cards)
                .into_any_element(),
        )
    }
}
