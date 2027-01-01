//! Painéis de plugin ao redor do palco: esquerda, direita (junto do Review), baixo e flutuante.

use std::sync::Arc;

use flux_protocol::{PluginBlockInstance, PluginState, tr};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{
    Shell,
    right_panel::{
        GithubHeader, RightPanelMode, browser_unavailable_view, right_panel_header,
        right_panel_picker_view, sidebar_terminal_view,
    },
    slots::{PaneDrag, RegionDrag, RegionTarget, ReviewPlace, SidebarSide, TabbarEdge},
};
use crate::{
    blocks::{plugin_ui::plugin_block_view, review::files_view},
    components::icon_button,
    motion,
    state::dock::Place,
    theme::Theme,
};

/// Borda arrastável.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Edge {
    Sidebar,
    ReviewLeft,
    ReviewRight,
    ReviewBottom,
    Left,
    Right,
    Bottom,
}

/// Estado do arraste de painel flutuante.
pub(super) struct FloatDrag {
    pub key: String,
    pub start_x: f32,
    pub start_y: f32,
    pub orig_x: f32,
    pub orig_y: f32,
    pub width: f32,
    pub active: bool,
}

/// Overlay independente do card flutuante: mover o mouse só notifica esta entity,
/// sem re-renderizar o `Shell` inteiro (chat/markdown/sidebar).
pub(super) struct FloatLayer {
    pub shell: WeakEntity<Shell>,
    pub pos: Option<(String, (f32, f32))>,
}

const FLOAT_DRAG_THRESHOLD: f32 = 4.0;
const PANEL_MIN: f32 = 180.;
const STAGE_MIN: f32 = 360.;
pub(super) const SIDEBAR_MIN: f32 = 160.;
pub(super) const SIDEBAR_MAX: f32 = 420.;
pub(super) const SIDEBAR_DEFAULT: f32 = 212.;

pub(super) fn should_animate_panel(
    animate: bool,
    generation: u64,
    resizing: bool,
    closing: bool,
) -> bool {
    !resizing && (closing || (animate && generation > 0))
}

/// Só o que o `plugin.toml` declara libera o botão; preferência antiga em `ui.json` não.
fn show_move_button(spec_place: Option<&str>) -> bool {
    spec_place.is_some_and(|p| p != "right")
}

/// Ouve o mouse na janela inteira. `on_mouse_move` de um `div` só dispara sob hover, e o card
/// flutuante usa `occlude()`: com o ponteiro sobre ele, o `Shell` não recebia o arraste.
fn window_mouse_move(
    listener: impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    listener(event, window, cx);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

fn clamp_float_size(
    spec_w: Option<f32>,
    spec_h: Option<f32>,
    win_w: f32,
    win_h: f32,
) -> (f32, f32) {
    let width = spec_w.unwrap_or(340.).clamp(220., (win_w - 32.).max(220.));
    let height = spec_h.unwrap_or(320.).clamp(160., (win_h - 64.).max(160.));
    (width, height)
}

fn clamp_float_pos(x: f32, y: f32, width: f32, height: f32, win_w: f32, win_h: f32) -> (f32, f32) {
    (
        x.clamp(8., (win_w - width - 8.).max(8.)),
        y.clamp(8., (win_h - height - 8.).max(8.)),
    )
}

impl Shell {
    pub(crate) fn start_review_drag(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let start = (event.position.x.into(), event.position.y.into());
        self.pane_drag = Some(PaneDrag::Review {
            start,
            active: false,
            target: None,
        });
        cx.stop_propagation();
        cx.notify();
    }
    fn panel_size(&self, place: Place, block: &PluginBlockInstance, limit: f32, cx: &App) -> f32 {
        let fallback = if place == Place::Bottom { 220. } else { 300. };
        self.prefs
            .sizes
            .get(place.as_str())
            .copied()
            .or_else(|| {
                let spec = self
                    .store
                    .read(cx)
                    .block_spec(&block.plugin_id, &block.block_id)?;
                spec.size.map(|s| s as f32)
            })
            .unwrap_or(fallback)
            .clamp(PANEL_MIN, (limit * 0.5).max(PANEL_MIN))
    }

    /// Painel escolhido em uma área; sem escolha, o primeiro.
    fn picked(&self, place: Place, list: &[PluginBlockInstance], cx: &App) -> Option<usize> {
        let id = self.store.read(cx).dock_active.get(&place)?;
        list.iter().position(|b| &b.id == id)
    }

    pub(super) fn drag_to(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabbar_move_armed {
            if event.pressed_button != Some(MouseButton::Left) {
                self.tabbar_move_armed = false;
                return;
            }
            self.tabbar_move_armed = false;
            if !window.is_maximized() && self.region_drag.is_none() && self.pane_drag.is_none() {
                gpui_kit::component::GlobalState::suppress_text_selection(cx);
                cx.stop_active_drag(window);
                window.start_window_move();
            }
            return;
        }
        if self.float_drag.is_none()
            && self.drag.is_none()
            && self.region_drag.is_none()
            && self.pane_drag.is_none()
        {
            return;
        }
        // Só arrasta enquanto o botão esquerdo estiver fisicamente pressionado.
        if event.pressed_button != Some(MouseButton::Left) {
            self.end_drag(cx);
            return;
        }
        let view = window.viewport_size();
        let (w, h): (f32, f32) = (view.width.into(), view.height.into());
        let (x, y): (f32, f32) = (event.position.x.into(), event.position.y.into());
        // Painel flutuante: sem throttle artificial; atualiza só o `FloatLayer`.
        if let Some(drag) = self.float_drag.as_mut() {
            if !drag.active {
                if (x - drag.start_x).hypot(y - drag.start_y) < FLOAT_DRAG_THRESHOLD {
                    return;
                }
                drag.active = true;
            }
            let nx = (drag.orig_x + x - drag.start_x)
                .round()
                .clamp(8., (w - drag.width - 8.).max(8.));
            let ny = (drag.orig_y + y - drag.start_y)
                .round()
                .clamp(8., (h - 80.).max(8.));
            let key = drag.key.clone();
            let mut changed = false;
            self.float_layer.update(cx, |layer, cx| {
                let next = (key, (nx, ny));
                if layer.pos.as_ref() != Some(&next) {
                    layer.pos = Some(next);
                    changed = true;
                    cx.notify();
                }
            });
            let _ = changed;
            return;
        }
        // Limita re-renders durante arraste (~80–120 FPS) para evitar queda de FPS em mouses 1000Hz.
        let now = std::time::Instant::now();
        if self
            .last_drag_tick
            .is_some_and(|t| now.duration_since(t) < std::time::Duration::from_millis(12))
        {
            return;
        }
        if let Some(drag) = self.pane_drag.as_mut() {
            let mut changed = false;
            match drag {
                PaneDrag::SwapPane { start, active, .. }
                | PaneDrag::TabToPane { start, active, .. } => {
                    if !*active && (x - start.0).hypot(y - start.1) >= 6.0 {
                        *active = true;
                        changed = true;
                    }
                }
                PaneDrag::Review {
                    start,
                    active,
                    target,
                } => {
                    if !*active && (x - start.0).hypot(y - start.1) >= 6.0 {
                        *active = true;
                        changed = true;
                    }
                    if *active {
                        let next_target = if y >= h * 0.72 {
                            Some(ReviewPlace::Bottom)
                        } else if x < w * 0.5 {
                            Some(ReviewPlace::Left)
                        } else {
                            Some(ReviewPlace::Right)
                        };
                        if next_target != *target {
                            *target = next_target;
                            changed = true;
                        }
                    }
                }
            }
            if changed {
                self.last_drag_tick = Some(now);
                cx.notify();
            }
            return;
        }
        if let Some((drag, prev_target)) = self.region_drag {
            let next_target = match drag {
                RegionDrag::Sidebar => {
                    if x >= w * 0.5 {
                        Some(RegionTarget::Right)
                    } else {
                        Some(RegionTarget::Left)
                    }
                }
                RegionDrag::Tabbar => {
                    if y >= h * 0.5 {
                        Some(RegionTarget::Bottom)
                    } else {
                        Some(RegionTarget::Top)
                    }
                }
            };
            if next_target != prev_target {
                self.region_drag = Some((drag, next_target));
                self.last_drag_tick = Some(now);
                cx.notify();
            }
            return;
        }
        let Some((edge, start, size)) = self.drag else {
            return;
        };
        match edge {
            Edge::Sidebar => {
                self.sidebar_animate = false;
                let max_w = (w * 0.45).clamp(SIDEBAR_MIN, SIDEBAR_MAX);
                self.sidebar_width = match self.sidebar_side {
                    SidebarSide::Left => (size + x - start).clamp(SIDEBAR_MIN, max_w),
                    SidebarSide::Right => (size + start - x).clamp(SIDEBAR_MIN, max_w),
                };
            }
            Edge::ReviewRight => {
                self.review_animate = false;
                self.review_opening = false;
                self.review_width = (size + start - x).clamp(320., (w * 0.8).max(320.));
            }
            Edge::ReviewLeft => {
                self.review_animate = false;
                self.review_opening = false;
                self.review_width = (size + x - start).clamp(320., (w * 0.8).max(320.));
            }
            Edge::ReviewBottom => {
                self.review_animate = false;
                self.review_opening = false;
                self.review_height = (size + start - y).clamp(180., (h * 0.5).max(180.));
            }
            Edge::Left => self.set_size(Place::Left, size + x - start, w),
            Edge::Right => self.set_size(Place::Right, size + start - x, w),
            Edge::Bottom => self.set_size(Place::Bottom, size + start - y, h),
        }
        self.last_drag_tick = Some(now);
        cx.notify();
    }

    fn set_size(&mut self, place: Place, size: f32, limit: f32) {
        let size = size.clamp(PANEL_MIN, (limit * 0.5).max(PANEL_MIN));
        self.prefs.sizes.insert(place.as_str().into(), size);
    }

    pub(super) fn end_drag(&mut self, cx: &mut Context<Self>) {
        self.tabbar_move_armed = false;
        self.last_drag_tick = None;
        if let Some(drag) = self.pane_drag.take() {
            match drag {
                PaneDrag::SwapPane {
                    from_idx,
                    active: true,
                    hover_idx: Some(to_idx),
                    ..
                } => {
                    self.store
                        .update(cx, |s, cx| s.swap_pane_slots(from_idx, to_idx, cx));
                    self.persist_prefs(cx);
                }
                PaneDrag::TabToPane {
                    tab_id,
                    active: true,
                    hover_idx: Some(to_idx),
                    ..
                } => {
                    self.store
                        .update(cx, |s, cx| s.assign_tab_to_pane(&tab_id, to_idx, cx));
                    self.persist_prefs(cx);
                }
                PaneDrag::Review {
                    active: true,
                    target: Some(place),
                    ..
                } => {
                    self.review_place = place;
                    self.store.update(cx, |s, _| {
                        s.dock_active.remove(&place.dock_place());
                    });
                    self.persist_prefs(cx);
                }
                _ => {}
            }
            cx.notify();
            return;
        }
        if let Some((drag, target)) = self.region_drag.take() {
            match (drag, target) {
                (RegionDrag::Sidebar, Some(RegionTarget::Left)) => {
                    self.sidebar_side = SidebarSide::Left;
                }
                (RegionDrag::Sidebar, Some(RegionTarget::Right)) => {
                    self.sidebar_side = SidebarSide::Right;
                }
                (RegionDrag::Tabbar, Some(RegionTarget::Top)) => {
                    self.tabbar_edge = TabbarEdge::Top;
                }
                (RegionDrag::Tabbar, Some(RegionTarget::Bottom)) => {
                    self.tabbar_edge = TabbarEdge::Bottom;
                }
                _ => {}
            }
            self.persist_prefs(cx);
            cx.notify();
            return;
        }
        if let Some(drag) = self.float_drag.take() {
            let final_pos = self.float_layer.update(cx, |layer, _| layer.pos.take());
            if drag.active
                && let Some((key, pos)) = final_pos
                && key == drag.key
            {
                self.prefs.float_pos.insert(key, pos);
                self.prefs.save();
            }
            cx.notify();
            return;
        }
        if let Some((edge, ..)) = self.drag.take() {
            match edge {
                Edge::Sidebar => {
                    self.sidebar_animate = false;
                    self.prefs.sidebar_width = Some(self.sidebar_width);
                }
                Edge::ReviewLeft | Edge::ReviewRight => {
                    self.review_animate = false;
                    self.prefs.review_width = Some(self.review_width);
                }
                Edge::ReviewBottom => {
                    self.review_animate = false;
                    self.prefs.review_height = Some(self.review_height);
                }
                _ => {}
            }
            self.prefs.save();
            cx.notify();
        }
    }

    pub(super) fn handle(&self, edge: Edge, size: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = self.theme;
        let active = self.drag.is_some_and(|(e, ..)| e == edge);
        let horizontal = matches!(edge, Edge::Bottom | Edge::ReviewBottom);
        let id = match edge {
            Edge::Sidebar => "sidebar-resize-handle",
            Edge::ReviewLeft => "review-left-resize-handle",
            Edge::ReviewRight => "review-right-resize-handle",
            Edge::ReviewBottom => "review-bottom-resize-handle",
            Edge::Left => "left-resize-handle",
            Edge::Right => "right-resize-handle",
            Edge::Bottom => "bottom-resize-handle",
        };
        let grip = div()
            .rounded_full()
            .when(active, |grip| grip.bg(rgb(theme.focus)));
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .map(|el| {
                if horizontal {
                    el.w_full().h(px(8.)).cursor_row_resize()
                } else {
                    el.h_full().w(px(8.)).cursor_col_resize()
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let at = if horizontal {
                        event.position.y
                    } else {
                        event.position.x
                    };
                    this.drag = Some((edge, at.into(), size));
                    cx.notify();
                }),
            )
            .child(if horizontal {
                grip.w(px(36.)).h(px(2.))
            } else {
                grip.w(px(2.)).h(px(36.))
            })
    }

    /// Abas de uma área com mais de um conteúdo. `None` é o Review.
    fn strip(
        &self,
        place: Place,
        entries: Vec<(Option<String>, String)>,
        selected: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let theme = self.theme;
        if entries.len() < 2 {
            return None;
        }
        let tabs = entries.into_iter().enumerate().map(|(i, (id, title))| {
            let on = id.as_deref() == selected;
            div()
                .id(SharedString::from(format!("strip-{}-{i}", place.as_str())))
                .px(px(9.))
                .py(px(3.))
                .rounded(px(crate::theme::radius::MD))
                .text_size(px(12.))
                .whitespace_nowrap()
                .cursor_pointer()
                .text_color(rgb(if on { theme.fg } else { theme.mut_ }))
                .when(on, |t| t.bg(rgb(theme.raise)))
                .hover(|t| t.bg(rgb(theme.hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |s, _| match &id {
                        Some(id) => {
                            s.dock_active.insert(place, id.clone());
                        }
                        None => {
                            s.dock_active.remove(&place);
                        }
                    });
                    cx.notify();
                }))
                .child(title)
        });
        Some(
            div()
                .flex()
                .flex_none()
                .gap(px(2.))
                .pb_1()
                .overflow_hidden()
                .children(tabs),
        )
    }

    fn panel(
        &self,
        block: &PluginBlockInstance,
        controls: Option<Div>,
        cx: &mut Context<Self>,
    ) -> Div {
        let shell_weak = cx.entity().downgrade();
        render_plugin_panel(self, block, controls, shell_weak, cx)
    }

    fn move_panel(&mut self, block: &PluginBlockInstance, place: Place, cx: &mut Context<Self>) {
        self.panel_menu = None;
        if place == Place::Tab {
            self.close_settings(cx);
        }
        self.prefs.places = self.store.update(cx, |s, _| {
            s.move_block(block, place);
            s.places.clone()
        });
        self.prefs.save();
        cx.notify();
    }

    /// Painéis encaixados que cabem na janela: (esquerda, direita, embaixo).
    fn docked_panels(
        &self,
        win_w: f32,
        cx: &App,
    ) -> (
        Vec<PluginBlockInstance>,
        Vec<PluginBlockInstance>,
        Vec<PluginBlockInstance>,
    ) {
        let (mut left, mut right, bottom) = {
            let s = self.store.read(cx);
            (
                s.docked(Place::Left),
                s.docked(Place::Right),
                s.docked(Place::Bottom),
            )
        };
        let review_shown = self.side_shown();
        let review_w = self.review_width.clamp(320., (win_w * 0.8).max(320.));
        let left_pick = self.picked(Place::Left, &left, cx);
        let right_pick = self.picked(Place::Right, &right, cx);
        let review_on_left =
            review_shown && self.review_place == ReviewPlace::Left && left_pick.is_none();
        let review_on_right =
            review_shown && self.review_place == ReviewPlace::Right && right_pick.is_none();
        let width_of = |place, list: &[PluginBlockInstance], at: usize| {
            list.get(at)
                .map_or(0., |b| self.panel_size(place, b, win_w, cx))
        };
        let left_w = if review_on_left {
            review_w
        } else {
            width_of(Place::Left, &left, left_pick.unwrap_or(0))
        };
        let right_w = if review_on_right {
            review_w
        } else {
            width_of(Place::Right, &right, right_pick.unwrap_or(0))
        };
        let sidebar = if self.collapsed {
            48.
        } else {
            self.sidebar_width
        };
        // Janela estreita: os painéis laterais dão lugar ao palco.
        if win_w - sidebar - left_w - right_w < STAGE_MIN {
            if !review_on_left {
                left.clear();
            }
            if !review_on_right {
                right.clear();
            }
        }
        (left, right, bottom)
    }

    /// Há um painel de plugin na coluna da direita? Então os botões da janela ficam nele.
    pub(super) fn right_column_is_panel(&self, win_w: f32, cx: &App) -> bool {
        let (_, right, _) = self.docked_panels(win_w, cx);
        let review_there = self.side_shown()
            && self.review_place == ReviewPlace::Right
            && self.picked(Place::Right, &right, cx).is_none();
        !review_there && !right.is_empty()
    }

    /// O palco com os painéis em volta.
    pub(super) fn dock_layout(
        &self,
        stage: AnyElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let view = window.viewport_size();
        let (win_w, win_h): (f32, f32) = (view.width.into(), view.height.into());
        let (left, right, bottom) = self.docked_panels(win_w, cx);
        let review_shown = self.side_shown();
        let review_place = self.review_place;
        let review_w = self.review_width.clamp(320., (win_w * 0.8).max(320.));
        let review_h = self.review_height.clamp(180., (win_h * 0.5).max(180.));

        let left_pick = self.picked(Place::Left, &left, cx);
        let right_pick = self.picked(Place::Right, &right, cx);
        let bottom_pick = self.picked(Place::Bottom, &bottom, cx);

        let review_on_left =
            review_shown && review_place == ReviewPlace::Left && left_pick.is_none();
        let review_on_right =
            review_shown && review_place == ReviewPlace::Right && right_pick.is_none();
        let review_on_bottom =
            review_shown && review_place == ReviewPlace::Bottom && bottom_pick.is_none();

        let width_of = |place, list: &[PluginBlockInstance], at: usize| {
            list.get(at)
                .map_or(0., |b| self.panel_size(place, b, win_w, cx))
        };
        let left_w = if review_on_left {
            review_w
        } else {
            width_of(Place::Left, &left, left_pick.unwrap_or(0))
        };
        let right_w = if review_on_right {
            review_w
        } else {
            width_of(Place::Right, &right, right_pick.unwrap_or(0))
        };

        let review_resizing = self.drag.is_some_and(|(e, ..)| {
            matches!(e, Edge::ReviewLeft | Edge::ReviewRight | Edge::ReviewBottom)
        });
        let review_closing = self.review_closing;
        let review_anim = self.review_anim;
        let animate_review = should_animate_panel(
            self.review_animate,
            review_anim,
            review_resizing,
            review_closing,
        );

        let mut center = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(stage);
        let panel_label = self.current_right_panel_mode(cx).title();
        let bottom_current = (!review_on_bottom)
            .then(|| bottom.get(bottom_pick.unwrap_or(0)).cloned())
            .flatten();
        if review_on_bottom || bottom_current.is_some() {
            let mut entries = titles(&bottom);
            if review_shown && review_place == ReviewPlace::Bottom {
                entries.insert(0, (None, panel_label.into()));
            }
            let selected = bottom_current.as_ref().map(|b| b.id.clone());
            let strip = self.strip(Place::Bottom, entries, selected.as_deref(), cx);
            let is_review = bottom_current.is_none();
            let (edge, height, content) = match &bottom_current {
                Some(block) => (
                    Edge::Bottom,
                    self.panel_size(Place::Bottom, block, win_h, cx),
                    self.panel(block, None, cx).into_any_element(),
                ),
                None => (Edge::ReviewBottom, review_h, self.review(window, cx)),
            };
            let bottom_box = div()
                .flex()
                .flex_col()
                .flex_none()
                .h(px(height))
                .min_w_0()
                .rounded(px(crate::theme::radius::XL))
                .bg(rgb(self.theme.pane))
                .overflow_hidden()
                .children(strip)
                .child(content);
            let bottom_el: AnyElement = if is_review && animate_review {
                let id = SharedString::from(if review_closing {
                    format!("review-wrap-close-{review_anim}")
                } else {
                    format!("review-wrap-open-{review_anim}")
                });
                // O conteúdo mantém o tamanho final e é só revelado: nada se reorganiza dentro dele.
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .min_h_0()
                    .overflow_hidden()
                    .child(bottom_box)
                    .with_animation(id, motion::gentle(motion::PANEL_MS), move |el, delta| {
                        let k = if review_closing { 1.0 - delta } else { delta };
                        el.h(px(height * k))
                    })
                    .into_any_element()
            } else {
                bottom_box.into_any_element()
            };
            center = center.child(self.handle(edge, height, cx)).child(bottom_el);
        }

        let mut row = div().flex().flex_1().min_w_0().min_h_0().overflow_hidden();
        let left_current = (!review_on_left)
            .then(|| left.get(left_pick.unwrap_or(0)).cloned())
            .flatten();
        if review_on_left || left_current.is_some() {
            let mut entries = titles(&left);
            if review_shown && review_place == ReviewPlace::Left {
                entries.insert(0, (None, panel_label.into()));
            }
            let selected = left_current.as_ref().map(|b| b.id.clone());
            let strip = self.strip(Place::Left, entries, selected.as_deref(), cx);
            let is_review = left_current.is_none();
            let edge = if review_on_left {
                Edge::ReviewLeft
            } else {
                Edge::Left
            };
            let content = match &left_current {
                Some(block) => self.panel(block, None, cx).into_any_element(),
                None => self.review(window, cx),
            };
            let left_box = div()
                .flex()
                .flex_col()
                .flex_none()
                .w(px(left_w))
                .min_h_0()
                .rounded(px(crate::theme::radius::XL))
                .bg(rgb(self.theme.pane))
                .overflow_hidden()
                .children(strip)
                .child(content);
            let left_el: AnyElement = if is_review && animate_review {
                let id = SharedString::from(if review_closing {
                    format!("review-wrap-close-{review_anim}")
                } else {
                    format!("review-wrap-open-{review_anim}")
                });
                // O conteúdo mantém o tamanho final e é só revelado: nada se reorganiza dentro dele.
                div()
                    .flex()
                    .justify_end()
                    .flex_none()
                    .min_h_0()
                    .overflow_hidden()
                    .child(left_box)
                    .with_animation(id, motion::gentle(motion::PANEL_MS), move |el, delta| {
                        let k = if review_closing { 1.0 - delta } else { delta };
                        el.w(px(left_w * k))
                    })
                    .into_any_element()
            } else {
                left_box.into_any_element()
            };
            row = row.child(left_el).child(self.handle(edge, left_w, cx));
        }
        row = row.child(center);

        let right_current = (!review_on_right)
            .then(|| right.get(right_pick.unwrap_or(0)).cloned())
            .flatten();
        if !review_on_right && right_current.is_none() {
            return row;
        }
        let mut entries = titles(&right);
        if review_shown && review_place == ReviewPlace::Right {
            entries.insert(0, (None, panel_label.into()));
        }
        let selected = right_current.as_ref().map(|b| b.id.clone());
        let strip = self.strip(Place::Right, entries, selected.as_deref(), cx);
        let is_review = right_current.is_none();
        let edge = if review_on_right {
            Edge::ReviewRight
        } else {
            Edge::Right
        };
        let mut controls = right_current.as_ref().and_then(|_| {
            let client = matches!(window.window_decorations(), Decorations::Client { .. });
            super::header::window_controls(self.theme, client, cx)
        });
        // Com abas, os botões dividem a linha com elas; sem abas, o cabeçalho do painel.
        let strip = strip.map(|strip| {
            div()
                .flex()
                .flex_none()
                .items_start()
                .pr(px(5.))
                .child(strip.flex_1())
                .children(controls.take())
        });
        let content = match &right_current {
            Some(block) => self.panel(block, controls, cx).into_any_element(),
            None => self.review(window, cx),
        };
        let right_box = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(right_w))
            .min_h_0()
            .rounded(px(crate::theme::radius::XL))
            .bg(rgb(self.theme.pane))
            .overflow_hidden()
            .children(strip)
            .child(content);
        let right_el: AnyElement = if is_review && animate_review {
            let id = SharedString::from(if review_closing {
                format!("review-wrap-close-{review_anim}")
            } else {
                format!("review-wrap-open-{review_anim}")
            });
            // O conteúdo mantém o tamanho final e é só revelado: nada se reorganiza dentro dele.
            div()
                .flex()
                .flex_none()
                .min_h_0()
                .overflow_hidden()
                .child(right_box)
                .with_animation(id, motion::gentle(motion::PANEL_MS), move |el, delta| {
                    let k = if review_closing { 1.0 - delta } else { delta };
                    el.w(px(right_w * k))
                })
                .into_any_element()
        } else {
            right_box.into_any_element()
        };
        row.child(self.handle(edge, right_w, cx)).child(right_el)
    }

    fn review(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let mode = self.current_right_panel_mode(cx);
        let (
            ws,
            has_drafts,
            browser_live,
            browser_open,
            browser_agent_activity,
            official,
            files,
            file_content,
            file_draft,
            dirty_files,
            orphaned_drafts,
            file_error,
            write_notice,
            sidebar_term_id,
            sidebar_term_info,
            sidebar_term_creating,
            sidebar_term_error,
            connected,
        ) = {
            let s = self.store.read(cx);
            let ws = s.focused_workspace();
            let has_drafts = ws.as_deref().is_some_and(|w| s.workspace_has_drafts(w));
            let draft = s.active_draft().cloned();
            let fc = s.ws_file.clone();
            let orphaned: Vec<_> = s.orphaned_drafts().into_iter().cloned().collect();
            let write_notice = if !s.connected {
                Some((
                    tr!(
                        "Sem conexão com o daemon — alterações ficam em rascunho até reconectar.",
                        "Not connected to the daemon — changes stay as drafts until reconnected."
                    ),
                    false,
                ))
            } else if !s.ui_privileged {
                Some((
                    tr!(
                        "Canal não autenticado — escrita indisponível.",
                        "Unauthenticated channel — writing unavailable."
                    ),
                    true,
                ))
            } else {
                None
            };
            let tid = ws
                .as_deref()
                .and_then(|w| s.sidebar_terminal_id(w))
                .map(str::to_owned);
            let tinfo = tid
                .as_deref()
                .and_then(|id| s.terminals.iter().find(|t| t.id == id))
                .cloned();
            let tcreating = ws
                .as_deref()
                .is_some_and(|w| s.sidebar_terminal_creating.contains_key(w));
            let terror = ws
                .as_deref()
                .and_then(|w| s.sidebar_terminal_errors.get(w))
                .cloned();
            let dirty = s
                .file_drafts
                .iter()
                .filter(|((w, _), _)| ws.as_deref() == Some(w.as_str()))
                .map(|((_, path), draft)| (path.clone(), draft.status))
                .collect::<std::collections::HashMap<_, _>>();
            (
                ws,
                has_drafts,
                s.browser_live(),
                s.browser.open,
                s.browser.agent_activity,
                s.official.clone(),
                Arc::clone(&s.ws_files),
                fc,
                draft,
                dirty,
                orphaned,
                s.ws_file_error.clone(),
                write_notice,
                tid,
                tinfo,
                tcreating,
                terror,
                s.connected,
            )
        };
        let allow_term_resize =
            !self.review_closing && !(self.review_animate && self.review_opening);
        let toggle = self.side_toggle(true, cx);
        let controls = self
            .controls_in_panel(cx)
            .then(|| {
                let client = matches!(window.window_decorations(), Decorations::Client { .. });
                super::header::window_controls(self.theme, client, cx)
            })
            .flatten();
        let header = right_panel_header(
            mode,
            self.assistant_open,
            has_drafts,
            browser_live,
            browser_open,
            browser_agent_activity,
            sidebar_term_id.is_some(),
            &{
                let gh = &self.store.read(cx).gh;
                GithubHeader {
                    repo: gh.repo().map(str::to_owned),
                    running: gh.running(),
                    unseen: gh.unseen,
                }
            },
            toggle,
            controls,
            self.theme,
            cx,
        );
        let body: AnyElement = match mode {
            RightPanelMode::Picker => right_panel_picker_view(
                browser_live,
                browser_open,
                &self.right_panel_focus,
                window,
                self.theme,
                cx,
            ),
            RightPanelMode::Files => files_view(
                ws.as_deref(),
                &self.store,
                &files,
                &self.file_tree,
                self.store.read(cx).browsing_files,
                file_content.as_deref(),
                file_draft.as_ref(),
                dirty_files,
                &orphaned_drafts,
                file_error.as_deref(),
                write_notice,
                self.close_modal_open,
                &self.file_search,
                &self.file_editor,
                &self.save_as_input,
                self.theme,
                cx,
            )
            .into_any_element(),
            RightPanelMode::Browser => {
                if browser_live {
                    self.browser_panel(self.theme, cx).into_any_element()
                } else {
                    browser_unavailable_view(
                        &official,
                        &self.right_panel_focus,
                        window,
                        self.theme,
                        cx,
                    )
                }
            }
            RightPanelMode::Github => self.github_panel_view(cx),
            RightPanelMode::Terminal => sidebar_terminal_view(
                ws.as_deref(),
                connected,
                sidebar_term_info.as_ref(),
                sidebar_term_id.as_deref(),
                sidebar_term_creating,
                sidebar_term_error.as_deref(),
                allow_term_resize,
                self.has_modal_overlay(),
                &self.sidebar_terminal_focus,
                self.sidebar_terminal_focus.is_focused(window),
                &self.store,
                self.theme,
                cx,
            ),
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .w_full()
            .h_full()
            .rounded(px(crate::theme::radius::XL))
            .bg(rgb(self.theme.pane))
            .overflow_hidden()
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// Fecha o painel flutuante aberto. `false` se não há nenhum.
    pub(super) fn close_float(&mut self, cx: &mut Context<Self>) -> bool {
        let list = self.store.read(cx).docked(Place::Float);
        let at = self.picked(Place::Float, &list, cx).unwrap_or(0);
        let Some(block) = list.get(at) else {
            return false;
        };
        self.store
            .update(cx, |s, cx| s.close_plugin_block(&block.id, cx));
        cx.notify();
        true
    }
}

fn render_plugin_panel(
    shell: &Shell,
    block: &PluginBlockInstance,
    controls: Option<Div>,
    shell_weak: WeakEntity<Shell>,
    cx: &App,
) -> Div {
    let theme: Theme = shell.theme;
    let store_ref = shell.store.read(cx);
    let (state, error) = store_ref
        .plugins
        .iter()
        .find(|p| p.id == block.plugin_id)
        .map_or((PluginState::Stopped, None), |p| (p.state, p.error.clone()));
    let place = store_ref.place_for(&block.plugin_id, &block.block_id);
    let spec_place = store_ref
        .block_spec(&block.plugin_id, &block.block_id)
        .map(|s| s.place.as_str());
    let show_move = show_move_button(spec_place);
    let menu_open = show_move && shell.panel_menu.as_deref() == Some(&block.id);
    let menu_id = block.id.clone();
    let close_id = block.id.clone();

    let menu = menu_open.then(|| {
        let rows = Place::ALL.into_iter().map(|(target, label)| {
            let block = block.clone();
            let weak = shell_weak.clone();
            div()
                .id(SharedString::from(format!("move-{}", target.as_str())))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(crate::theme::radius::MD))
                .cursor_pointer()
                .text_size(px(12.5))
                .when(target == place, |r| r.bg(rgb(theme.hover)))
                .hover(|r| r.bg(rgb(theme.hover)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.move_panel(&block, target, cx);
                    });
                })
                .child(label)
        });
        div()
            .occlude()
            .absolute()
            .top(px(34.))
            .right(px(6.))
            .w(px(132.))
            .p_1()
            .rounded(px(crate::theme::radius::LG))
            .bg(rgb(theme.raise))
            .border_1()
            .border_color(rgb(theme.line))
            .shadow_lg()
            .children(rows)
    });

    let weak_move = shell_weak.clone();
    let weak_close = shell_weak;
    // Encaixado, o painel se recolhe para o lado dele; o único X da tela é o da janela.
    let collapse = match place {
        Place::Right => Some("chevrons-right"),
        Place::Left => Some("chevrons-left"),
        Place::Bottom => Some("chevrons-down"),
        _ => None,
    };
    let close = icon_button(
        SharedString::from(format!("panel-close-{}", block.id)),
        theme,
        collapse.unwrap_or("x"),
        if collapse.is_some() {
            tr!("Recolher painel", "Collapse panel")
        } else {
            tr!("Fechar painel", "Close panel")
        },
    )
    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    .on_click(move |_, _, cx| {
        let _ = weak_close.update(cx, |this, cx| {
            this.panel_menu = None;
            this.store
                .update(cx, |s, cx| s.close_plugin_block(&close_id, cx));
            cx.notify();
        });
    });
    let mut close = Some(close);
    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .h(px(36.))
        .pl(px(if collapse.is_some() { 5. } else { 12. }))
        .pr(px(5.))
        .children(collapse.and_then(|_| close.take()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_weight(FontWeight::MEDIUM)
                .child(block.title.clone()),
        )
        .when(show_move, |h| {
            h.child(
                icon_button(
                    SharedString::from(format!("panel-move-{}", block.id)),
                    theme,
                    "move",
                    tr!("Mover painel", "Move panel"),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    let _ = weak_move.update(cx, |this, cx| {
                        this.panel_menu = match &this.panel_menu {
                            Some(open) if *open == menu_id => None,
                            _ => Some(menu_id.clone()),
                        };
                        cx.notify();
                    });
                }),
            )
        })
        .children(close.take())
        .children(controls);

    let body = plugin_block_view(
        block,
        state,
        error.as_deref(),
        &shell.plugin_inputs,
        &shell.store,
        theme,
    );
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .rounded(px(crate::theme::radius::XL))
        .bg(rgb(theme.pane))
        .child(header)
        .child(body)
        .children(menu)
}

impl Render for FloatLayer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(shell_entity) = self.shell.upgrade() else {
            return div().into_any_element();
        };
        let shell = shell_entity.read(cx);
        let list = shell.store.read(cx).docked(Place::Float);
        let at = shell
            .store
            .read(cx)
            .dock_active
            .get(&Place::Float)
            .and_then(|id| list.iter().position(|b| &b.id == id))
            .unwrap_or(0);
        let Some(block) = list.get(at) else {
            return div().into_any_element();
        };
        let (spec_w, spec_h, anchor) = {
            let store = shell.store.read(cx);
            let spec = store.block_spec(&block.plugin_id, &block.block_id);
            (
                spec.and_then(|s| s.width.or(s.size)).map(|v| v as f32),
                spec.and_then(|s| s.height).map(|v| v as f32),
                spec.and_then(|s| s.anchor.clone())
                    .unwrap_or_else(|| "top-right".into()),
            )
        };
        let view = window.viewport_size();
        let (win_w, win_h): (f32, f32) = (view.width.into(), view.height.into());
        let (width, height) = clamp_float_size(spec_w, spec_h, win_w, win_h);
        let key = format!("{}/{}", block.plugin_id, block.block_id);
        let pad = 16.;
        let (default_x, default_y) = match anchor.as_str() {
            "top-left" => (pad, 52.),
            "bottom-left" => (pad, (win_h - height - pad).max(16.)),
            "bottom-right" => (
                (win_w - width - pad).max(16.),
                (win_h - height - pad).max(16.),
            ),
            "center" => (
                ((win_w - width) * 0.5).max(16.),
                ((win_h - height) * 0.5).max(16.),
            ),
            _ => ((win_w - width - pad).max(16.), 52.),
        };
        let live = self
            .pos
            .as_ref()
            .filter(|(k, _)| k == &key)
            .map(|(_, p)| *p);
        let (raw_x, raw_y) = live
            .or_else(|| shell.prefs.float_pos.get(&key).copied())
            .unwrap_or((default_x, default_y));
        let (pos_x, pos_y) = clamp_float_pos(raw_x, raw_y, width, height, win_w, win_h);

        let theme = shell.theme;
        let strip = (list.len() >= 2).then(|| {
            let entries = titles(&list);
            let selected = Some(block.id.as_str());
            let tabs = entries.into_iter().enumerate().map(|(i, (id, title))| {
                let on = id.as_deref() == selected;
                let weak = self.shell.clone();
                div()
                    .id(SharedString::from(format!("strip-float-{i}")))
                    .px(px(9.))
                    .py(px(3.))
                    .rounded(px(crate::theme::radius::MD))
                    .text_size(px(12.))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .text_color(rgb(if on { theme.fg } else { theme.mut_ }))
                    .when(on, |t| t.bg(rgb(theme.raise)))
                    .hover(|t| t.bg(rgb(theme.hover)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.store.update(cx, |s, _| match &id {
                                Some(id) => {
                                    s.dock_active.insert(Place::Float, id.clone());
                                }
                                None => {
                                    s.dock_active.remove(&Place::Float);
                                }
                            });
                            cx.notify();
                        });
                    })
                    .child(title)
            });
            div()
                .flex()
                .flex_none()
                .gap(px(2.))
                .pb_1()
                .overflow_hidden()
                .children(tabs)
        });

        let panel_el = render_plugin_panel(shell, block, None, self.shell.clone(), cx);
        let drag_key = key;
        let weak_down = self.shell.clone();
        let weak_up = self.shell.clone();
        let weak_drag = self.shell.clone();
        let card = div()
            .id(SharedString::from(format!("float-panel-{}", block.id)))
            .occlude()
            .absolute()
            .left(px(pos_x))
            .top(px(pos_y))
            .flex()
            .flex_col()
            .w(px(width))
            .max_w(px(width))
            .h(px(height))
            .max_h(px(height))
            .overflow_hidden()
            .rounded(px(crate::theme::radius::LG))
            .bg(rgb(theme.pane))
            .shadow_lg()
            .cursor_grab()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |layer, event: &MouseDownEvent, _, cx| {
                    if event.click_count >= 2 {
                        layer.pos = None;
                        let _ = weak_down.update(cx, |this, cx| {
                            this.prefs.float_pos.remove(&drag_key);
                            this.prefs.save();
                            cx.notify();
                        });
                        return;
                    }
                    let (mx, my): (f32, f32) = (event.position.x.into(), event.position.y.into());
                    let _ = weak_down.update(cx, |this, _| {
                        this.float_drag = Some(FloatDrag {
                            key: drag_key.clone(),
                            start_x: mx,
                            start_y: my,
                            orig_x: pos_x,
                            orig_y: pos_y,
                            width,
                            active: false,
                        });
                    });
                }),
            )
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                let _ = weak_up.update(cx, |this, cx| this.end_drag(cx));
            })
            .children(strip)
            .child(panel_el);
        div()
            .child(window_mouse_move(move |event, window, cx| {
                let _ = weak_drag.update(cx, |this, cx| {
                    if this.float_drag.is_some() {
                        this.drag_to(event, window, cx);
                    }
                });
            }))
            .child(card)
            .into_any_element()
    }
}

fn titles(list: &[PluginBlockInstance]) -> Vec<(Option<String>, String)> {
    list.iter()
        .map(|b| (Some(b.id.clone()), b.title.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        Context, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, div,
    };

    use super::{clamp_float_pos, clamp_float_size, show_move_button, window_mouse_move};

    #[core::prelude::v1::test]
    fn move_button_only_when_plugin_declares_other_place() {
        assert!(!show_move_button(Some("right")));
        assert!(!show_move_button(None));
        for place in ["float", "left", "bottom", "tab"] {
            assert!(show_move_button(Some(place)));
        }
    }

    struct Occluded(std::rc::Rc<std::cell::Cell<usize>>);

    impl Render for Occluded {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let moves = self.0.clone();
            div()
                .size_full()
                .child(window_mouse_move(move |_, _, _| moves.set(moves.get() + 1)))
                .child(div().occlude().absolute().size_full())
        }
    }

    #[gpui::test]
    fn drag_receives_mouse_moves_over_an_occluding_card(cx: &mut gpui::TestAppContext) {
        let moves = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = moves.clone();
        let (_, cx) = cx.add_window_view(|_, _| Occluded(seen));
        cx.run_until_parked();
        cx.simulate_mouse_move(
            gpui::point(gpui::px(20.), gpui::px(20.)),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        assert!(moves.get() > 0);
    }

    #[core::prelude::v1::test]
    fn float_size_and_pos_are_clamped_to_viewport() {
        let (w, h) = clamp_float_size(Some(900.), Some(700.), 600., 500.);
        assert_eq!(w, 568.);
        assert_eq!(h, 436.);
        let (x, y) = clamp_float_pos(500., 400., w, h, 600., 500.);
        assert_eq!(x, 24.);
        assert_eq!(y, 56.);
        let (x0, y0) = clamp_float_pos(-50., -10., w, h, 600., 500.);
        assert_eq!(x0, 8.);
        assert_eq!(y0, 8.);
    }

    #[core::prelude::v1::test]
    fn sidebar_and_review_do_not_reanimate_after_resize_drag() {
        use super::should_animate_panel;

        // Antes de qualquer toggle/abertura: sem animação.
        assert!(!should_animate_panel(false, 0, false, false));
        // Após toggle/abertura explícita: anima enquanto não está redimensionando.
        assert!(should_animate_panel(true, 1, false, false));
        // Durante o arraste: sem animação.
        assert!(!should_animate_panel(true, 1, true, false));
        // Após soltar o arraste (resizing=false, gen>0 mantido, animate=false):
        // NÃO deve remontar with_animation nem piscar para 48px/0px.
        assert!(!should_animate_panel(false, 1, false, false));
        // Próximo toggle/abertura usa nova geração e volta a animar.
        assert!(should_animate_panel(true, 2, false, false));
        // Fechamento explícito anima mesmo após um resize.
        assert!(should_animate_panel(false, 2, false, true));
    }
}
