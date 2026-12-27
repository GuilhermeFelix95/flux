//! Painéis de plugin ao redor do palco: esquerda, direita (junto do Review), baixo e flutuante.

use std::sync::Arc;

use flux_protocol::{PluginBlockInstance, PluginState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{
    Shell,
    slots::{RegionDrag, RegionTarget, SidebarSide, TabbarEdge},
};
use crate::{
    blocks::{plugin_ui::plugin_block_view, review::review_drawer},
    components::icon_button,
    state::dock::Place,
};

/// Borda arrastável.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Edge {
    Review,
    Left,
    Right,
    Bottom,
}

const PANEL_MIN: f32 = 180.;
const STAGE_MIN: f32 = 360.;

impl Shell {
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
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.float_drag.is_none() && self.drag.is_none() && self.region_drag.is_none() {
            return;
        }
        // Só arrasta enquanto o botão esquerdo estiver fisicamente pressionado.
        if event.pressed_button != Some(MouseButton::Left) {
            self.end_drag(cx);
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
        let view = window.viewport_size();
        let (w, h): (f32, f32) = (view.width.into(), view.height.into());
        let (x, y): (f32, f32) = (event.position.x.into(), event.position.y.into());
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
        if let Some((ref key, sx, sy, ox, oy)) = self.float_drag {
            let nx = (ox + x - sx).round().clamp(8., (w - 140.).max(8.));
            let ny = (oy + y - sy).round().clamp(8., (h - 80.).max(8.));
            if self.prefs.float_pos.get(key) != Some(&(nx, ny)) {
                self.prefs.float_pos.insert(key.clone(), (nx, ny));
                self.last_drag_tick = Some(now);
                cx.notify();
            }
            return;
        }
        let Some((edge, start, size)) = self.drag else {
            return;
        };
        match edge {
            Edge::Review => self.review_width = (size + start - x).clamp(320., (w * 0.8).max(320.)),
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
        self.last_drag_tick = None;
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
        if self.float_drag.take().is_some() {
            self.prefs.save();
            cx.notify();
            return;
        }
        if let Some((edge, ..)) = self.drag.take() {
            if edge == Edge::Review {
                self.prefs.review_width = Some(self.review_width);
            }
            self.prefs.save();
            cx.notify();
        }
    }

    fn handle(&self, edge: Edge, size: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = self.theme;
        let active = self.drag.is_some_and(|(e, ..)| e == edge);
        let horizontal = edge == Edge::Bottom;
        let id = match edge {
            Edge::Review => "review-resize-handle",
            Edge::Left => "left-resize-handle",
            Edge::Right => "right-resize-handle",
            Edge::Bottom => "bottom-resize-handle",
        };
        let grip = div()
            .rounded_full()
            .bg(rgb(if active { theme.acc } else { theme.line }));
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
                .rounded(px(7.))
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

    fn panel(&self, block: &PluginBlockInstance, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let (state, error) = self
            .store
            .read(cx)
            .plugins
            .iter()
            .find(|p| p.id == block.plugin_id)
            .map_or((PluginState::Stopped, None), |p| (p.state, p.error.clone()));
        let place = self
            .store
            .read(cx)
            .place_for(&block.plugin_id, &block.block_id);
        let menu_open = self.panel_menu.as_deref() == Some(&block.id);
        let menu_id = block.id.clone();
        let close_id = block.id.clone();

        let menu = menu_open.then(|| {
            let rows = Place::ALL.into_iter().map(|(target, label)| {
                let block = block.clone();
                div()
                    .id(SharedString::from(format!("move-{}", target.as_str())))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .when(target == place, |r| r.bg(rgb(theme.hover)))
                    .hover(|r| r.bg(rgb(theme.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.move_panel(&block, target, cx);
                    }))
                    .child(label)
            });
            div()
                .occlude()
                .absolute()
                .top(px(34.))
                .right(px(6.))
                .w(px(132.))
                .p_1()
                .rounded(px(9.))
                .bg(rgb(theme.raise))
                .border_1()
                .border_color(rgb(theme.line))
                .shadow_lg()
                .children(rows)
        });

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(36.))
            .pl(px(12.))
            .pr(px(5.))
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
            .child(
                icon_button(
                    SharedString::from(format!("panel-move-{}", block.id)),
                    theme,
                    "move",
                    "Mover painel",
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.panel_menu = match &this.panel_menu {
                        Some(open) if *open == menu_id => None,
                        _ => Some(menu_id.clone()),
                    };
                    cx.notify();
                })),
            )
            .child(
                icon_button(
                    SharedString::from(format!("panel-close-{}", block.id)),
                    theme,
                    "x",
                    "Fechar painel",
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.panel_menu = None;
                    this.store
                        .update(cx, |s, cx| s.close_plugin_block(&close_id, cx));
                    cx.notify();
                })),
            );

        let body = plugin_block_view(
            block,
            state,
            error.as_deref(),
            &self.plugin_inputs,
            &self.store,
            theme,
            cx,
        );
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(theme.line))
            .bg(rgb(theme.pane))
            .child(header)
            .child(body)
            .children(menu)
    }

    fn move_panel(&mut self, block: &PluginBlockInstance, place: Place, cx: &mut Context<Self>) {
        self.panel_menu = None;
        if place == Place::Tab {
            self.settings_open = false;
        }
        self.prefs.places = self.store.update(cx, |s, _| {
            s.move_block(block, place);
            s.places.clone()
        });
        self.prefs.save();
        cx.notify();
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
        let (mut left, mut right, bottom) = {
            let s = self.store.read(cx);
            (
                s.docked(Place::Left),
                s.docked(Place::Right),
                s.docked(Place::Bottom),
            )
        };
        let review_shown = self.review_open && !self.settings_open;
        let review_w = self.review_width.clamp(320., (win_w * 0.8).max(320.));
        let right_pick = self.picked(Place::Right, &right, cx);
        let review_on = review_shown && right_pick.is_none();

        // Janela estreita: os painéis laterais dão lugar ao palco.
        let left_pick = self.picked(Place::Left, &left, cx).unwrap_or(0);
        let width_of = |place, list: &[PluginBlockInstance], at: usize| {
            list.get(at)
                .map_or(0., |b| self.panel_size(place, b, win_w, cx))
        };
        let left_w = width_of(Place::Left, &left, left_pick);
        let right_w = if review_on {
            review_w
        } else {
            width_of(Place::Right, &right, right_pick.unwrap_or(0))
        };
        let sidebar = if self.collapsed { 48. } else { 212. };
        if win_w - sidebar - left_w - right_w < STAGE_MIN {
            left.clear();
            if !review_on {
                right.clear();
            }
        }

        let mut center = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(stage);
        let bottom_at = self.picked(Place::Bottom, &bottom, cx).unwrap_or(0);
        if let Some(block) = bottom.get(bottom_at) {
            let height = self.panel_size(Place::Bottom, block, win_h, cx);
            let strip = self.strip(Place::Bottom, titles(&bottom), Some(&block.id), cx);
            center = center.child(self.handle(Edge::Bottom, height, cx)).child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .h(px(height))
                    .children(strip)
                    .child(self.panel(block, cx)),
            );
        }

        let mut row = div().flex().flex_1().min_w_0().min_h_0().overflow_hidden();
        if let Some(block) = left.get(left_pick) {
            let strip = self.strip(Place::Left, titles(&left), Some(&block.id), cx);
            row = row
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .w(px(left_w))
                        .min_h_0()
                        .children(strip)
                        .child(self.panel(block, cx)),
                )
                .child(self.handle(Edge::Left, left_w, cx));
        }
        row = row.child(center);

        let current = (!review_on)
            .then(|| right.get(right_pick.unwrap_or(0)).cloned())
            .flatten();
        if !review_on && current.is_none() {
            return row;
        }
        let mut entries = titles(&right);
        if review_shown {
            entries.insert(0, (None, "Review".into()));
        }
        let selected = current.as_ref().map(|b| b.id.clone());
        let strip = self.strip(Place::Right, entries, selected.as_deref(), cx);
        let edge = if review_on { Edge::Review } else { Edge::Right };
        let content = match &current {
            Some(block) => self.panel(block, cx).into_any_element(),
            None => self.review(review_w, cx),
        };
        row.child(self.handle(edge, right_w, cx)).child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w(px(right_w))
                .min_h_0()
                .children(strip)
                .child(content),
        )
    }

    fn review(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let (status, diff_rows, diff_path, files, file_content) = {
            let s = self.store.read(cx);
            (
                Arc::clone(&s.ws_status),
                Arc::clone(&s.ws_diff_rows),
                s.ws_diff_path.clone(),
                Arc::clone(&s.ws_files),
                s.ws_file.clone(),
            )
        };
        review_drawer(
            self.review_tab,
            &status,
            &diff_rows,
            diff_path.as_deref(),
            &files,
            file_content.as_deref(),
            &self.file_search,
            width,
            self.drag.is_some_and(|(e, ..)| e == Edge::Review),
            self.review_anim,
            self.theme,
            cx,
        )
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

    pub(super) fn float_panel(&self, window: &Window, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let list = self.store.read(cx).docked(Place::Float);
        let block = list.get(self.picked(Place::Float, &list, cx).unwrap_or(0))?;
        let (spec_w, spec_h, anchor) = {
            let store = self.store.read(cx);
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
        let width = spec_w
            .unwrap_or(340.)
            .clamp(220., (win_w - 32.).max(220.));
        let height = spec_h
            .unwrap_or(320.)
            .clamp(160., (win_h - 64.).max(160.));
        let key = format!("{}/{}", block.plugin_id, block.block_id);
        let pad = 16.;
        let (default_x, default_y) = match anchor.as_str() {
            "top-left" => (pad, 52.),
            "bottom-left" => (pad, (win_h - height - pad).max(16.)),
            "bottom-right" => ((win_w - width - pad).max(16.), (win_h - height - pad).max(16.)),
            "center" => (
                ((win_w - width) * 0.5).max(16.),
                ((win_h - height) * 0.5).max(16.),
            ),
            _ => ((win_w - width - pad).max(16.), 52.),
        };
        let (pos_x, pos_y) = self
            .prefs
            .float_pos
            .get(&key)
            .map(|&(x, y)| {
                (
                    x.clamp(8., (win_w - width - 8.).max(8.)),
                    y.clamp(8., (win_h - height - 8.).max(8.)),
                )
            })
            .unwrap_or((default_x, default_y));

        let drag_key = key.clone();
        let strip = self.strip(Place::Float, titles(&list), Some(&block.id), cx);
        Some(
            div()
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
                .rounded(px(10.))
                .bg(rgb(self.theme.pane))
                .shadow_lg()
                .cursor_grab()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        if event.click_count >= 2 {
                            this.prefs.float_pos.remove(&drag_key);
                            this.prefs.save();
                            cx.notify();
                            return;
                        }
                        let (mx, my): (f32, f32) =
                            (event.position.x.into(), event.position.y.into());
                        this.float_drag = Some((drag_key.clone(), mx, my, pos_x, pos_y));
                        cx.notify();
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.end_drag(cx)),
                )
                .children(strip)
                .child(self.panel(block, cx)),
        )
    }
}

fn titles(list: &[PluginBlockInstance]) -> Vec<(Option<String>, String)> {
    list.iter()
        .map(|b| (Some(b.id.clone()), b.title.clone()))
        .collect()
}
