//! Tabelas Markdown com barra horizontal fina sempre visível sob a tabela
//! (somente quando há excesso de largura), arrastável, Shift+roda e gesto
//! lateral. Renderiza o source original com `TextView::markdown` nativo (sem
//! parser recursivo) preservando formatação inline, links, HTML e seleção.

use std::{
    cell::RefCell,
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    rc::Rc,
};

use gpui_kit::base::OngoingScrollExt as _;
use gpui_kit::component::{
    scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode},
    text::{MarkdownNode, MarkdownParseContext, TextView, TextViewStyle, markdown_ast},
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme::Theme;

pub const TABLE_NODE: &str = "flux-table";
const CELL_PAD_X: f32 = 12.;
const CELL_WRAP_MAX_LINES: f32 = 2.0;
const CELL_WRAP_MIN_PX: f32 = 160.0;
const CELL_WRAP_MAX_PX: f32 = 480.0;
const TABLE_BORDER_PX: f32 = 2.0;
const SCROLLBAR_STRIP_H: f32 = 12.;

#[derive(Clone, Debug)]
struct ParsedTable {
    /// Chave estável durante o streaming (baseada em `offset` + `start`, sem `end`).
    id: usize,
    source: SharedString,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

struct TableScrollState {
    handle: ScrollHandle,
    cached_key: (u32, u64),
    cached_min_w: f32,
}

impl TableScrollState {
    fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            cached_key: (0, 0),
            cached_min_w: 0.,
        }
    }
}

fn source_hash(source: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    hasher.finish()
}

fn plain_text(nodes: &[markdown_ast::Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            markdown_ast::Node::Text(t) => out.push_str(&t.value),
            markdown_ast::Node::InlineCode(c) => out.push_str(&c.value),
            markdown_ast::Node::Html(h) => out.push_str(&h.value),
            markdown_ast::Node::InlineMath(m) => out.push_str(&m.value),
            markdown_ast::Node::Strong(s) => out.push_str(&plain_text(&s.children)),
            markdown_ast::Node::Emphasis(e) => out.push_str(&plain_text(&e.children)),
            markdown_ast::Node::Delete(d) => out.push_str(&plain_text(&d.children)),
            markdown_ast::Node::Link(l) => out.push_str(&plain_text(&l.children)),
            markdown_ast::Node::Image(img) => out.push_str(&img.alt),
            markdown_ast::Node::Break(_) => out.push(' '),
            other => {
                if let Some(children) = other.children() {
                    out.push_str(&plain_text(children));
                }
            }
        }
    }
    out
}

/// Intercepta `mdast::Node::Table` antes do renderer embutido de `gpui-base`,
/// preservando `.text()` e `.markdown()` para acessibilidade e `Ctrl+A`.
pub fn parse_table_block(
    node: &markdown_ast::Node,
    cx: &MarkdownParseContext<'_>,
) -> Option<MarkdownNode> {
    let markdown_ast::Node::Table(table) = node else {
        return None;
    };
    let source = cx.node_source(node)?.to_owned();
    let mut rows_iter = table.children.iter().filter_map(|child| match child {
        markdown_ast::Node::TableRow(row) => Some(
            row.children
                .iter()
                .map(|cell| match cell {
                    markdown_ast::Node::TableCell(tc) => plain_text(&tc.children),
                    _ => String::new(),
                })
                .collect::<Vec<_>>(),
        ),
        _ => None,
    });
    let headers = rows_iter.next().unwrap_or_default();
    let rows: Vec<Vec<String>> = rows_iter.collect();

    let mut plain_lines = Vec::with_capacity(1 + rows.len());
    if !headers.is_empty() {
        plain_lines.push(headers.join("\t"));
    }
    for row in &rows {
        plain_lines.push(row.join("\t"));
    }
    let plain = SharedString::from(plain_lines.join("\n"));
    let source_shared = SharedString::from(source);

    let start = node.position().map(|p| p.start.offset).unwrap_or(0);
    let parsed = ParsedTable {
        id: table_id(cx.offset(), start),
        source: source_shared.clone(),
        headers,
        rows,
    };
    Some(
        MarkdownNode::new(TABLE_NODE, parsed)
            .text(plain)
            .markdown(source_shared),
    )
}

fn measure_text_width(text: &str, font_size: f32, bold: bool, window: &mut Window) -> f32 {
    if text.is_empty() {
        return 0.;
    }
    let mut font = window.text_style().font();
    if bold {
        font.weight = FontWeight::SEMIBOLD;
    }
    let run = TextRun {
        len: text.len(),
        font,
        color: hsla(0., 0., 1., 1.),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window.text_system().shape_line(
        SharedString::from(text.to_owned()),
        px(font_size),
        &[run],
        None,
    );
    f32::from(shaped.width)
}

/// Mesma heurística de piso do `gpui-base`: colunas moderadas podem quebrar até
/// ~2 linhas, mantendo largura legível antes de ativar scroll horizontal.
fn min_table_width(table: &ParsedTable, font_size: f32, window: &mut Window) -> f32 {
    let cols = table
        .headers
        .len()
        .max(table.rows.iter().map(Vec::len).max().unwrap_or(0));
    if cols == 0 {
        return 0.;
    }
    let mut col_w = vec![0.0_f32; cols];
    for (i, header) in table.headers.iter().enumerate() {
        let w = measure_text_width(header, font_size, true, window) + CELL_PAD_X * 2.;
        col_w[i] = col_w[i].max(w);
    }
    for row in &table.rows {
        for (i, cell) in row.iter().enumerate() {
            let w = measure_text_width(cell, font_size, false, window) + CELL_PAD_X * 2.;
            col_w[i] = col_w[i].max(w);
        }
    }
    col_w
        .into_iter()
        .map(|w| {
            (w / CELL_WRAP_MAX_LINES)
                .clamp(CELL_WRAP_MIN_PX, CELL_WRAP_MAX_PX)
                .min(w)
        })
        .sum::<f32>()
        + TABLE_BORDER_PX
        + cols.saturating_sub(1) as f32
}

/// Overlay invisível que captura Shift+roda e gesto horizontal na fase de captura
/// (antes do `overflow_y_scroll()` do chat), com trava de eixo por gesto.
struct TableWheelCatcher {
    id: ElementId,
    scroll_handle: ScrollHandle,
    rendered_overflow: bool,
}

impl Element for TableWheelCatcher {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style {
            position: Position::Absolute,
            ..Default::default()
        };
        style.inset.top = px(0.).into();
        style.inset.left = px(0.).into();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
        // Roda depois do prepaint do viewport irmão: compara o overflow medido
        // com o estado da barra renderizada e só solicita refresh se divergir.
        let vw = f32::from(self.scroll_handle.viewport_bounds().size.width);
        let cw = f32::from(self.scroll_handle.content_size().width);
        let now_overflow = vw > 0. && cw > vw + 0.5;
        if now_overflow != self.rendered_overflow {
            window.on_next_frame(|window, _| window.refresh());
        }
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        let line_height = window.line_height();
        let view_id = window.current_view();
        let scroll_handle = self.scroll_handle.clone();
        let hitbox_id = hitbox.id;
        let ongoing_scroll = global_id
            .map(|id| {
                window.with_element_state::<Rc<RefCell<OngoingScroll>>, _>(id, |state, _| {
                    let state = state.unwrap_or_default();
                    (state.clone(), state)
                })
            })
            .unwrap_or_default();

        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if !(phase.capture() && hitbox_id.should_handle_scroll(window)) {
                return;
            }
            let max_x = (scroll_handle.content_size().width
                - scroll_handle.viewport_bounds().size.width)
                .max(px(0.));
            if max_x <= px(0.5) {
                return;
            }
            let mut delta = event.delta.pixel_delta(line_height);
            let shift_wheel = event.modifiers.shift && (!delta.y.is_zero() || !delta.x.is_zero());
            if !shift_wheel {
                if event.delta.precise() {
                    ongoing_scroll
                        .borrow_mut()
                        .lock_axis(&mut delta, event.touch_phase);
                }
                if !delta.x.is_zero() && !delta.y.is_zero() {
                    if delta.x.abs() > delta.y.abs() {
                        delta.y = px(0.);
                    } else {
                        delta.x = px(0.);
                    }
                }
            }
            let horizontal_gesture = !delta.x.is_zero() && delta.y.is_zero();
            if !shift_wheel && !horizontal_gesture {
                return;
            }
            let dx = if !delta.x.is_zero() { delta.x } else { delta.y };
            let mut offset = scroll_handle.offset();
            let current = offset.x.clamp(-max_x, px(0.));
            let next = (current + dx).clamp(-max_x, px(0.));
            if next != current {
                offset.x = next;
                scroll_handle.set_offset(offset);
                cx.notify(view_id);
            }
            cx.stop_propagation();
        });
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static LAST_TABLE_SCROLL: RefCell<Option<ScrollHandle>> =
        const { RefCell::new(None) };
}

#[allow(clippy::too_many_arguments)]
pub fn render_table_block(
    view_key: &str,
    node: &MarkdownNode,
    style: TextViewStyle,
    inline_code_style: StyleRefinement,
    font_size: f32,
    theme: Theme,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(table) = node.data::<ParsedTable>() else {
        return div().child(node.as_text().to_owned()).into_any_element();
    };
    let table_id = format!("md-tbl-{view_key}-{}", table.id);
    let state_entity = window.use_keyed_state(
        ElementId::from(SharedString::from(format!("{table_id}-state"))),
        cx,
        |_, _| TableScrollState::new(),
    );

    let cache_key = (font_size.to_bits(), source_hash(&table.source));
    let (scroll_handle, cached_min_w, cached_hit) = {
        let s = state_entity.read(cx);
        (s.handle.clone(), s.cached_min_w, s.cached_key == cache_key)
    };
    #[cfg(test)]
    LAST_TABLE_SCROLL.with(|slot| *slot.borrow_mut() = Some(scroll_handle.clone()));

    let min_w = if cached_hit {
        cached_min_w
    } else {
        let computed = min_table_width(table, font_size, window);
        state_entity.update(cx, |s, _| {
            s.cached_key = cache_key;
            s.cached_min_w = computed;
        });
        computed
    };

    let viewport_w = f32::from(scroll_handle.viewport_bounds().size.width);
    let content_w = f32::from(scroll_handle.content_size().width);
    let overflow = viewport_w > 0. && content_w > viewport_w + 0.5;

    // Sem parser recursivo: o TextView::markdown nativo renderiza a tabela com
    // toda a formatação inline (negrito, código, links, HTML) e seleção nativa.
    let inner_table = TextView::markdown(
        SharedString::from(format!("{table_id}-inner")),
        table.source.clone(),
    )
    .style(style)
    .inline_code_style(inline_code_style)
    .selectable(true);

    div()
        .id(SharedString::from(table_id.clone()))
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .child(
            div()
                .id(SharedString::from(format!("{table_id}-viewport")))
                .debug_selector(|| "md-table-viewport".to_owned())
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .track_scroll(&scroll_handle)
                .child(div().min_w_full().w(px(min_w)).child(inner_table)),
        )
        .when(overflow, |container| {
            container.child(
                div()
                    .id(SharedString::from(format!("{table_id}-bar")))
                    .debug_selector(|| "md-table-scrollbar".to_owned())
                    .relative()
                    .w_full()
                    .h(px(SCROLLBAR_STRIP_H))
                    .rounded_b(px(6.))
                    .bg(rgb(theme.raise))
                    .border_1()
                    .border_t_0()
                    .border_color(rgb(theme.line))
                    .child(
                        Scrollbar::horizontal(&scroll_handle)
                            .id(SharedString::from(format!("{table_id}-sb")))
                            .mode(ScrollbarMode::Always)
                            .viewport_from_layout()
                            .styles(|s| {
                                s.track(|t| t.width(px(SCROLLBAR_STRIP_H)))
                                    .thumb(|t| t.width(px(6.)).inset(px(3.)).radius(px(3.)))
                            }),
                    ),
            )
        })
        .child(TableWheelCatcher {
            id: ElementId::from(SharedString::from(format!("{table_id}-wheel"))),
            scroll_handle,
            rendered_overflow: overflow,
        })
        .into_any_element()
}

fn table_id(fragment: usize, start: usize) -> usize {
    fragment + start
}

#[cfg(test)]
mod tests {
    use super::table_id;

    #[test]
    fn table_id_survives_incremental_markdown() {
        let full = table_id(0, 50);
        let appended = table_id(50, 0);
        eprintln!("documento={full}, fragmento={appended}");
        assert_eq!(full, appended);
        assert_ne!(full, table_id(50, 1));
    }
}
