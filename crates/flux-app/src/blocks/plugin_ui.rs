//! Renderizador recursivo nativo GPUI para a árvore `UiNode` v1 do Block SDK (LPP).

use std::collections::HashMap;

use flux_protocol::{
    MAX_PLUGIN_LIST_ITEMS, MAX_PLUGIN_NODES, PluginBlockInstance, PluginState, tr, trf,
};
use gpui_kit::component::{
    highlighter::HighlightTheme,
    input::{Input, InputState},
    text::{TextView, TextViewStyle},
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::{Value, json};

use crate::{
    state::Store,
    theme::{MONO_FONT, MONO_SIZE, Theme},
};

/// Teto rígido de nós `UiNode` renderizados por bloco para impedir que um plugin degrade o FPS.
const MAX_PLUGIN_DIFF_LINES: usize = 150;
const MAX_PLUGIN_CODE_BYTES: usize = 32 * 1024;
const MAX_PLUGIN_CHART_SERIES: usize = 8;
const MAX_PLUGIN_CHART_POINTS: usize = 64;

/// Resolve um token do tema (`"bg"`, `"pane"`, `"acc"`, etc.) ou hex `#RRGGBB` / `#RRGGBBAA`
/// para `0xRRGGBBAA`.
pub fn resolve_color(spec: &str, theme: Theme) -> Option<u32> {
    let rgb24 = match spec.trim() {
        "bg" => Some(theme.bg),
        "pane" => Some(theme.pane),
        "raise" => Some(theme.raise),
        "hover" => Some(theme.hover),
        "line" => Some(theme.line),
        "focus" => Some(theme.focus),
        "fg" => Some(theme.fg),
        "mut" => Some(theme.mut_),
        "acc" => Some(theme.acc),
        "warn" => Some(theme.warn),
        "ok" => Some(theme.ok),
        "bad" => Some(theme.bad),
        raw => {
            let hex = raw.strip_prefix('#')?;
            if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return u32::from_str_radix(hex, 16).ok().map(|v| (v << 8) | 0xff);
            }
            if hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return u32::from_str_radix(hex, 16).ok();
            }
            return None;
        }
    };
    rgb24.map(|v| (v << 8) | 0xff)
}

fn tone_colors(tone: &str, theme: Theme) -> (u32, u32) {
    match tone {
        "accent" => (theme.acc, theme.tint(theme.acc)),
        "success" => (theme.ok, theme.tint(theme.ok)),
        "warning" => (theme.warn, theme.tint(theme.warn)),
        "danger" => (theme.bad, theme.tint(theme.bad)),
        _ => (theme.mut_, theme.tint(theme.mut_)),
    }
}

/// Especificação de um nó `input` encontrada na árvore `UiNode` para sincronizar `InputState`.
pub struct PluginInputSpec {
    pub key: String,
    pub block_id: String,
    pub action_id: String,
    pub placeholder: String,
    pub initial_value: String,
}

pub fn plugin_input_key(block_id: &str, action_id: &str) -> String {
    format!("{block_id}:{action_id}")
}

/// Varre recursivamente uma árvore `UiNode` coletando nós `type == "input"`.
pub fn collect_input_specs(node: &Value, block_id: &str, out: &mut Vec<PluginInputSpec>) {
    collect_inputs_rec(node, block_id, out, 0);
}

fn collect_inputs_rec(node: &Value, block_id: &str, out: &mut Vec<PluginInputSpec>, depth: u8) {
    if depth > 24 {
        return;
    }
    match node["type"].as_str().unwrap_or_default() {
        "input" => {
            let action_id = node["id"].as_str().unwrap_or("input").to_owned();
            let key = plugin_input_key(block_id, &action_id);
            if !out.iter().any(|s| s.key == key) {
                out.push(PluginInputSpec {
                    key,
                    block_id: block_id.to_owned(),
                    action_id,
                    placeholder: node["placeholder"].as_str().unwrap_or_default().to_owned(),
                    initial_value: node["value"].as_str().unwrap_or_default().to_owned(),
                });
            }
        }
        "vstack" | "hstack" | "box" => {
            if let Some(children) = node["children"].as_array() {
                for ch in children {
                    collect_inputs_rec(ch, block_id, out, depth + 1);
                }
            }
        }
        "scroll" => {
            if let Some(ch) = node.get("child") {
                collect_inputs_rec(ch, block_id, out, depth + 1);
            }
        }
        "split" => {
            for child in [node.get("first"), node.get("second")]
                .into_iter()
                .flatten()
            {
                collect_inputs_rec(child, block_id, out, depth + 1);
            }
        }
        _ => {}
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ChartPoint {
    label: Option<String>,
    value: f64,
}

#[derive(Clone, Debug, PartialEq)]
struct ChartSeries {
    name: Option<String>,
    color: Option<u32>,
    points: Vec<ChartPoint>,
}

#[derive(Debug, PartialEq)]
struct ChartData {
    labels: Vec<String>,
    series: Vec<ChartSeries>,
}

fn chart_number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

fn chart_value(value: &Value) -> Option<f64> {
    if let Some(number) = chart_number(value) {
        return Some(number);
    }
    let object = value.as_object()?;
    ["value", "y", "v"]
        .into_iter()
        .find_map(|key| object.get(key).and_then(chart_number))
}

fn chart_label(value: &Value) -> Option<String> {
    let object = value.as_object()?;
    for key in ["label", "name", "x"] {
        match object.get(key) {
            Some(Value::String(text)) if !text.is_empty() => return Some(text.clone()),
            Some(Value::Number(number)) => return Some(number.to_string()),
            _ => {}
        }
    }
    None
}

fn chart_series_name(value: &Value) -> Option<String> {
    ["name", "label"].into_iter().find_map(|key| {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    })
}

fn parse_chart_data(node: &Value, theme: Theme) -> ChartData {
    let mut series = Vec::new();
    let mut inline = Vec::new();
    if let Some(items) = node["series"].as_array() {
        for item in items {
            if let Some(number) = chart_number(item) {
                if inline.len() < MAX_PLUGIN_CHART_POINTS {
                    inline.push(ChartPoint {
                        label: None,
                        value: number,
                    });
                }
                continue;
            }
            let nested_values = item.as_array().or_else(|| {
                item.get("values")
                    .or_else(|| item.get("data"))
                    .or_else(|| item.get("points"))
                    .and_then(Value::as_array)
            });
            if let Some(values) = nested_values {
                if series.len() >= MAX_PLUGIN_CHART_SERIES {
                    continue;
                }
                let points = values
                    .iter()
                    .take(MAX_PLUGIN_CHART_POINTS)
                    .filter_map(|point| {
                        let value = chart_value(point)?;
                        Some(ChartPoint {
                            label: chart_label(point),
                            value,
                        })
                    })
                    .collect::<Vec<_>>();
                if !points.is_empty() {
                    let name = chart_series_name(item);
                    let color = item
                        .get("color")
                        .and_then(Value::as_str)
                        .and_then(|spec| resolve_color(spec, theme));
                    series.push(ChartSeries {
                        name,
                        color,
                        points,
                    });
                }
            } else if let Some(value) = chart_value(item)
                && inline.len() < MAX_PLUGIN_CHART_POINTS
            {
                inline.push(ChartPoint {
                    label: chart_label(item),
                    value,
                });
            }
        }
    }
    if !inline.is_empty() && series.len() < MAX_PLUGIN_CHART_SERIES {
        series.push(ChartSeries {
            name: None,
            color: None,
            points: inline,
        });
    }
    let labels: Vec<String> = node["labels"]
        .as_array()
        .or_else(|| node["categories"].as_array())
        .map(|items| {
            items
                .iter()
                .take(MAX_PLUGIN_CHART_POINTS)
                .map(|item| match item {
                    Value::String(text) => text.clone(),
                    Value::Number(number) => number.to_string(),
                    _ => String::new(),
                })
                .collect()
        })
        .unwrap_or_else(|| {
            series
                .iter()
                .find_map(|series| {
                    let has_labels = series
                        .points
                        .iter()
                        .any(|point| point.label.as_ref().is_some_and(|label| !label.is_empty()));
                    has_labels.then(|| {
                        series
                            .points
                            .iter()
                            .map(|point| point.label.clone().unwrap_or_default())
                            .collect()
                    })
                })
                .unwrap_or_default()
        });
    ChartData { labels, series }
}

fn chart_range(series: &[ChartSeries]) -> (f64, f64) {
    let mut min = 0.0_f64;
    let mut max = 0.0_f64;
    for point in series.iter().flat_map(|series| series.points.iter()) {
        min = min.min(point.value);
        max = max.max(point.value);
    }
    if max - min <= f64::EPSILON {
        (min, min + 1.0)
    } else {
        (min, max)
    }
}

fn chart_series_color(series: &ChartSeries, index: usize, theme: Theme) -> u32 {
    series.color.unwrap_or_else(|| {
        let palette = [theme.fg, theme.mut_, theme.acc, theme.focus, theme.line];
        palette[index % palette.len()]
    })
}

fn paint_line_chart(
    bounds: Bounds<Pixels>,
    values: &[Vec<f64>],
    colors: &[u32],
    min: f64,
    max: f64,
    theme: Theme,
    window: &mut Window,
) {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let origin_x = f32::from(bounds.origin.x);
    let origin_y = f32::from(bounds.origin.y);
    let pad_x = 8.0_f32;
    let pad_y = 8.0_f32;
    let plot_w = (width - pad_x * 2.0).max(0.0);
    let plot_h = (height - pad_y * 2.0).max(0.0);
    if plot_w <= 0.0 || plot_h <= 0.0 {
        return;
    }
    let grid_color = rgba((theme.line << 8) | 0x80);
    for step in 0..=4 {
        let y = origin_y + pad_y + plot_h * (step as f32 / 4.0);
        window.paint_quad(fill(
            Bounds {
                origin: point(px(origin_x + pad_x), px(y)),
                size: size(px(plot_w), px(1.0)),
            },
            grid_color,
        ));
    }
    let max_points = values.iter().map(Vec::len).max().unwrap_or(0);
    if max_points == 0 {
        return;
    }
    let span = (max - min).max(f64::EPSILON);
    for (series_index, points) in values.iter().enumerate() {
        if points.is_empty() {
            continue;
        }
        let color = colors.get(series_index).copied().unwrap_or(theme.acc);
        let mut coords = Vec::with_capacity(points.len());
        for (index, value) in points.iter().enumerate() {
            let x = if max_points <= 1 {
                origin_x + pad_x + plot_w * 0.5
            } else {
                origin_x + pad_x + plot_w * (index as f32 / (max_points - 1) as f32)
            };
            let normalized = ((value - min) / span).clamp(0.0, 1.0) as f32;
            let y = origin_y + pad_y + plot_h * (1.0 - normalized);
            coords.push((x, y));
        }
        if coords.len() >= 2 {
            let mut builder = PathBuilder::stroke(px(1.8));
            builder.move_to(point(px(coords[0].0), px(coords[0].1)));
            for (x, y) in coords.iter().skip(1) {
                builder.line_to(point(px(*x), px(*y)));
            }
            if let Ok(path) = builder.build() {
                window.paint_path(path, rgb(color));
            }
        }
        for (x, y) in coords {
            window.paint_quad(fill(
                Bounds {
                    origin: point(px(x - 2.0), px(y - 2.0)),
                    size: size(px(4.0), px(4.0)),
                },
                rgb(color),
            ));
        }
    }
}

fn render_bar_chart_plot(data: &ChartData, theme: Theme) -> AnyElement {
    let (min, max) = chart_range(&data.series);
    let span = (max - min).max(f64::EPSILON);
    let zero_from_bottom = ((-min) / span).clamp(0.0, 1.0) as f32;
    let categories = data
        .series
        .iter()
        .map(|series| series.points.len())
        .max()
        .unwrap_or(0)
        .min(MAX_PLUGIN_CHART_POINTS);
    let columns = (0..categories)
        .map(|category| {
            let bars = data
                .series
                .iter()
                .enumerate()
                .filter_map(|(series_index, series)| {
                    let point = series.points.get(category)?;
                    let color = chart_series_color(series, series_index, theme);
                    let fraction = (point.value.abs() / span).clamp(0.0, 1.0) as f32;
                    let mut bar = div()
                        .debug_selector(move || format!("pui-chart-bar-{series_index}-{category}"))
                        .absolute()
                        .left(px(0.5))
                        .right(px(0.5))
                        .h(relative(fraction))
                        .rounded(px(crate::theme::radius::SM))
                        .bg(rgb(color));
                    if point.value >= 0.0 {
                        bar = bar.bottom(relative(zero_from_bottom));
                    } else {
                        bar = bar.top(relative((1.0 - zero_from_bottom).clamp(0.0, 1.0)));
                    }
                    Some(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(bar)
                            .into_any_element(),
                    )
                })
                .collect::<Vec<_>>();
            div()
                .relative()
                .flex()
                .flex_row()
                .flex_1()
                .min_w_0()
                .h_full()
                .gap(px(2.0))
                .children(bars)
                .into_any_element()
        })
        .collect::<Vec<_>>();
    div()
        .debug_selector(|| "pui-chart-plot".to_owned())
        .relative()
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .w_full()
        .p(px(6.0))
        .rounded(px(crate::theme::radius::MD))
        .bg(rgb(theme.hover))
        .border_1()
        .border_color(rgb(theme.line))
        .overflow_hidden()
        .children(columns)
        .into_any_element()
}

fn render_line_chart_plot(data: &ChartData, theme: Theme) -> AnyElement {
    let (min, max) = chart_range(&data.series);
    let values = data
        .series
        .iter()
        .map(|series| {
            series
                .points
                .iter()
                .map(|point| point.value)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let colors = data
        .series
        .iter()
        .enumerate()
        .map(|(index, series)| chart_series_color(series, index, theme))
        .collect::<Vec<_>>();
    let chart = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            paint_line_chart(bounds, &values, &colors, min, max, theme, window);
        },
    )
    .size_full();
    div()
        .debug_selector(|| "pui-chart-plot".to_owned())
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .rounded(px(crate::theme::radius::MD))
        .bg(rgb(theme.hover))
        .border_1()
        .border_color(rgb(theme.line))
        .overflow_hidden()
        .child(chart)
        .into_any_element()
}

fn render_chart(node: &Value, theme: Theme) -> AnyElement {
    let kind = node["kind"].as_str().unwrap_or("bar");
    let height = node["height"]
        .as_f64()
        .map(|value| value as f32)
        .unwrap_or(140.0)
        .clamp(64.0, 480.0);
    let data = parse_chart_data(node, theme);
    let categories = data
        .series
        .iter()
        .map(|series| series.points.len())
        .max()
        .unwrap_or(0)
        .min(MAX_PLUGIN_CHART_POINTS);
    let has_points = categories > 0;
    let mut root = div()
        .debug_selector(|| "pui-chart".to_owned())
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .h(px(height))
        .gap(px(6.0));
    let legend = data
        .series
        .iter()
        .enumerate()
        .filter_map(|(index, series)| {
            let name = series.name.as_ref()?;
            let color = chart_series_color(series, index, theme);
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex_none()
                            .w(px(8.0))
                            .h(px(8.0))
                            .rounded_full()
                            .bg(rgb(color)),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(theme.mut_))
                            .child(name.clone()),
                    )
                    .into_any_element(),
            )
        })
        .collect::<Vec<_>>();
    if !legend.is_empty() {
        root = root.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .children(legend),
        );
    }
    let plot = if !has_points {
        div()
            .debug_selector(|| "pui-chart-plot".to_owned())
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_center()
            .justify_center()
            .rounded(px(crate::theme::radius::MD))
            .bg(rgb(theme.hover))
            .border_1()
            .border_color(rgb(theme.line))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.mut_))
                    .child(tr!("Sem dados", "No data")),
            )
            .into_any_element()
    } else if kind == "line" {
        render_line_chart_plot(&data, theme)
    } else {
        render_bar_chart_plot(&data, theme)
    };
    root = root.child(plot);
    if has_points && data.labels.iter().any(|label| !label.is_empty()) {
        let labels = (0..categories)
            .map(|index| {
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_center()
                    .text_size(px(10.0))
                    .text_color(rgb(theme.mut_))
                    .child(data.labels.get(index).cloned().unwrap_or_default())
            })
            .collect::<Vec<_>>();
        root = root.child(
            div()
                .flex()
                .w_full()
                .min_w_0()
                .gap(px(4.0))
                .children(labels),
        );
    }
    root.into_any_element()
}

pub fn plugin_block_view(
    block: &PluginBlockInstance,
    plugin_state: PluginState,
    plugin_error: Option<&str>,
    inputs: &HashMap<String, (Entity<InputState>, Subscription)>,
    store: &Entity<Store>,
    theme: Theme,
) -> AnyElement {
    if plugin_state == PluginState::Crashed {
        let pid = block.plugin_id.clone();
        let target = store.clone();
        return div()
            .flex()
            .flex_col()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_3()
            .p_6()
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme.bad))
                    .child(trf!(
                        "Plugin `{}` encerrou inesperadamente",
                        "Plugin `{}` exited unexpectedly",
                        block.plugin_id
                    )),
            )
            .children(plugin_error.map(|err| {
                div()
                    .max_w(px(460.))
                    .text_center()
                    .text_size(px(12.))
                    .text_color(rgb(theme.mut_))
                    .child(err.to_owned())
            }))
            .child(
                div()
                    .id(SharedString::from(format!("restart-blk-{}", block.id)))
                    .px_3()
                    .py(px(7.))
                    .rounded(px(crate::theme::radius::MD))
                    .bg(rgb(theme.fg))
                    .text_color(rgb(theme.pane))
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(12.5))
                    .cursor_pointer()
                    .active(|b| b.opacity(0.8))
                    .on_click(move |_, _, cx| target.update(cx, |s, _| s.plugin_restart(&pid)))
                    .child(tr!("Reiniciar plugin", "Restart plugin")),
            )
            .into_any_element();
    }

    let Some(root) = &block.root else {
        return div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .text_size(px(12.5))
            .text_color(rgb(theme.mut_))
            .child(tr!("Carregando bloco do plugin…", "Loading plugin block…"))
            .into_any_element();
    };

    let mut seq = 0usize;
    let tree = render_node(root, &block.id, inputs, store, theme, &mut seq, 0);
    let truncated = (seq >= MAX_PLUGIN_NODES).then(|| {
        div()
            .p_2()
            .text_size(px(11.5))
            .text_color(rgb(theme.warn))
            .child(trf!(
                "Conteúdo cortado: limite de {MAX_PLUGIN_NODES} componentes.",
                "Content cut off: limit of {MAX_PLUGIN_NODES} components."
            ))
    });
    div()
        .id(SharedString::from(format!("pblk-scroll-{}", block.id)))
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_w_0()
        .min_h_0()
        .overflow_x_hidden()
        .overflow_y_scroll()
        .child(tree)
        .children(truncated)
        .into_any_element()
}

/// Renderiza um slot substituído por plugin (`sidebar`, `tabbar` ou `header`) via `UiNode`.
pub fn plugin_slot_view(
    plugin_id: &str,
    slot: flux_protocol::SlotKind,
    root: &Value,
    inputs: &HashMap<String, (Entity<InputState>, Subscription)>,
    store: &Entity<Store>,
    theme: Theme,
) -> AnyElement {
    let target_id = format!("slot:{plugin_id}:{}", slot.as_str());
    let mut seq = 0usize;
    render_node(root, &target_id, inputs, store, theme, &mut seq, 0)
}

fn render_node(
    node: &Value,
    block_id: &str,
    inputs: &HashMap<String, (Entity<InputState>, Subscription)>,
    store: &Entity<Store>,
    theme: Theme,
    seq: &mut usize,
    depth: u8,
) -> AnyElement {
    if depth > 24 || *seq >= MAX_PLUGIN_NODES {
        return div().into_any_element();
    }
    *seq += 1;
    let uid = *seq;
    let kind = node["type"].as_str().unwrap_or_default();

    match kind {
        "box" => {
            let is_row = matches!(node["direction"].as_str(), Some("row"));
            let mut el = div().flex().min_w_0().max_w_full();
            el = if is_row {
                let wrap = node["wrap"].as_bool().unwrap_or(true);
                if wrap {
                    el.flex_row().flex_wrap()
                } else {
                    el.flex_row().overflow_hidden()
                }
            } else {
                let el = el.flex_col();
                if node["wrap"].as_bool().unwrap_or(false) {
                    el.flex_wrap()
                } else {
                    el
                }
            };
            if node["flex"].as_bool().unwrap_or(false)
                || node["flex"].as_f64().is_some_and(|v| v > 0.0)
            {
                el = el.flex_1().min_w_0();
            }
            if let Some(gap) = node["gap"].as_f64() {
                el = el.gap(px(gap as f32));
            }
            if let Some(pad) = node["padding"].as_f64() {
                el = el.p(px(pad as f32));
            }
            if let Some(px_v) = node["px"].as_f64() {
                el = el.px(px(px_v as f32));
            }
            if let Some(py_v) = node["py"].as_f64() {
                el = el.py(px(py_v as f32));
            }
            if let Some(w) = node["width"].as_f64() {
                el = el.w(px(w as f32)).max_w_full();
            }
            if let Some(h) = node["height"].as_f64() {
                el = el.h(px(h as f32));
            }
            if let Some(mw) = node["min_width"].as_f64() {
                el = el.min_w(px(mw as f32));
            }
            if let Some(mw) = node["max_width"].as_f64() {
                el = el.max_w(px(mw as f32));
            }
            match node["align"].as_str() {
                Some("start") => el = el.items_start(),
                Some("center") => el = el.items_center(),
                Some("end") => el = el.items_end(),
                _ => {}
            }
            match node["justify"].as_str() {
                Some("between") => el = el.justify_between(),
                Some("center") => el = el.justify_center(),
                Some("end") => el = el.justify_end(),
                Some("start") => el = el.justify_start(),
                _ => {}
            }
            if let Some(bg) = node["bg"].as_str().and_then(|s| resolve_color(s, theme)) {
                el = el.bg(rgba(bg));
            }
            if let Some(bc) = node["border_color"]
                .as_str()
                .and_then(|s| resolve_color(s, theme))
            {
                let bw = node["border_width"].as_f64().unwrap_or(1.0) as f32;
                el = el.border(px(bw.clamp(0.0, 6.0))).border_color(rgba(bc));
            }
            if let Some(r) = node["radius"].as_f64() {
                el = el.rounded(px(r as f32));
            }
            if let Some(fg) = node["color"].as_str().and_then(|s| resolve_color(s, theme)) {
                el = el.text_color(rgba(fg));
            }
            if let Some(op) = node["opacity"].as_f64() {
                el = el.opacity((op as f32).clamp(0.0, 1.0));
            }
            if let Some(children) = node["children"].as_array() {
                for ch in children {
                    el = el.child(render_node(
                        ch,
                        block_id,
                        inputs,
                        store,
                        theme,
                        seq,
                        depth + 1,
                    ));
                }
            }
            let hbg = node["hover_bg"]
                .as_str()
                .and_then(|s| resolve_color(s, theme));
            let action = node["action_id"].as_str().filter(|s| !s.is_empty());
            if hbg.is_none() && action.is_none() {
                return el.into_any_element();
            }
            // Só aloca ID interativo quando o `box` tem clique ou hover.
            let mut stateful = el.id(SharedString::from(format!("pui-box-{block_id}-{uid}")));
            if let Some(hbg) = hbg {
                stateful = stateful.hover(move |b| b.bg(rgba(hbg)));
            }
            if let Some(action_id) = action {
                let act = action_id.to_owned();
                let payload = node.get("payload").cloned().unwrap_or(Value::Null);
                let target = store.clone();
                let bid = block_id.to_owned();
                stateful = stateful
                    .cursor_pointer()
                    .active(|b| b.opacity(0.8))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        target.update(cx, |s, _| {
                            s.plugin_block_action(&bid, &act, payload.clone());
                        });
                    });
            }
            stateful.into_any_element()
        }
        "vstack" | "hstack" => {
            let mut container = div().flex().w_full().min_w_0();
            container = if kind == "vstack" {
                container.flex_col()
            } else {
                let wrap = node["wrap"].as_bool().unwrap_or(true);
                if wrap {
                    container.flex_row().flex_wrap().items_center()
                } else {
                    container.flex_row().items_center().overflow_hidden()
                }
            };
            if let Some(gap) = node["gap"].as_f64() {
                container = container.gap(px(gap as f32));
            }
            if let Some(pad) = node["padding"].as_f64() {
                container = container.p(px(pad as f32));
            }
            match node["justify"].as_str() {
                Some("between") => container = container.justify_between(),
                Some("center") => container = container.justify_center(),
                Some("end") => container = container.justify_end(),
                _ => {}
            }
            if let Some(children) = node["children"].as_array() {
                for ch in children {
                    container = container.child(render_node(
                        ch,
                        block_id,
                        inputs,
                        store,
                        theme,
                        seq,
                        depth + 1,
                    ));
                }
            }
            container.into_any_element()
        }
        "scroll" => {
            let child = node
                .get("child")
                .map(|c| render_node(c, block_id, inputs, store, theme, seq, depth + 1));
            div()
                .id(SharedString::from(format!("pui-scr-{block_id}-{uid}")))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .children(child)
                .into_any_element()
        }
        "text" => {
            let value = node["value"].as_str().unwrap_or_default().to_owned();
            let variant = node["variant"].as_str().unwrap_or("body");
            let mut el = div().min_w_0().max_w_full().child(value);
            el = match variant {
                "title" => el.text_size(px(15.)).font_weight(FontWeight::SEMIBOLD),
                "muted" => el.text_size(px(12.)).text_color(rgb(theme.mut_)),
                "mono" => el.font_family(MONO_FONT).text_size(px(MONO_SIZE)),
                _ => el.text_size(px(13.)),
            };
            if let Some(tone) = node["tone"].as_str() {
                let (fg, _) = tone_colors(tone, theme);
                el = el.text_color(rgb(fg));
            }
            el.into_any_element()
        }
        "markdown" => {
            let content = node["content"].as_str().unwrap_or_default().to_owned();
            let style = TextViewStyle {
                highlight_theme: if theme.dark {
                    HighlightTheme::default_dark()
                } else {
                    HighlightTheme::default_light()
                },
                ..Default::default()
            };
            TextView::markdown(
                SharedString::from(format!("pui-md-{block_id}-{uid}")),
                content,
            )
            .style(style)
            .selectable(true)
            .into_any_element()
        }
        "code" => {
            let raw = node["content"].as_str().unwrap_or_default();
            let content = if raw.len() > MAX_PLUGIN_CODE_BYTES {
                let mut end = MAX_PLUGIN_CODE_BYTES;
                while !raw.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}…", &raw[..end])
            } else {
                raw.to_owned()
            };
            div()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .p_3()
                .rounded(px(crate::theme::radius::MD))
                .bg(rgb(theme.hover))
                .border_1()
                .border_color(rgb(theme.line))
                .font_family(MONO_FONT)
                .text_size(px(MONO_SIZE - 1.))
                .child(content)
                .into_any_element()
        }
        "diff" => {
            let patch = node["unified"].as_str().unwrap_or_default();
            let add_bg = theme.tint(theme.ok);
            let del_bg = theme.tint(theme.bad);
            let lines: Vec<AnyElement> = patch
                .lines()
                .filter(|l| {
                    !l.starts_with("diff --git")
                        && !l.starts_with("index ")
                        && !l.starts_with("---")
                        && !l.starts_with("+++")
                        && !l.starts_with("@@")
                })
                .take(MAX_PLUGIN_DIFF_LINES)
                .map(|line| {
                    let (bg, sign, color, body) = if let Some(rest) = line.strip_prefix('+') {
                        (Some(add_bg), "+", theme.ok, rest)
                    } else if let Some(rest) = line.strip_prefix('-') {
                        (Some(del_bg), "-", theme.bad, rest)
                    } else {
                        (
                            None,
                            " ",
                            theme.mut_,
                            line.strip_prefix(' ').unwrap_or(line),
                        )
                    };
                    div()
                        .flex()
                        .gap_2()
                        .px_2()
                        .font_family(MONO_FONT)
                        .text_size(px(MONO_SIZE - 1.))
                        .when_some(bg, |el, c| el.bg(rgba(c)))
                        .child(div().flex_none().text_color(rgb(color)).child(sign))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(rgb(theme.fg))
                                .child(body.to_owned()),
                        )
                        .into_any_element()
                })
                .collect();
            div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .rounded(px(crate::theme::radius::MD))
                .border_1()
                .border_color(rgb(theme.line))
                .overflow_hidden()
                .children(lines)
                .into_any_element()
        }
        "badge" => {
            let label = node["label"].as_str().unwrap_or_default().to_owned();
            let tone = node["tone"].as_str().unwrap_or("neutral");
            let (fg, bg) = tone_colors(tone, theme);
            div()
                .flex_none()
                .max_w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .px(px(8.))
                .py(px(2.))
                .rounded_full()
                .bg(rgba(bg))
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(fg))
                .child(label)
                .into_any_element()
        }
        "input" => {
            let action_id = node["id"].as_str().unwrap_or("input").to_owned();
            let submit_label = node["submit_label"]
                .as_str()
                .unwrap_or(tr!("Enviar", "Send"))
                .to_owned();
            let key = plugin_input_key(block_id, &action_id);
            let Some((entity, _)) = inputs.get(&key) else {
                return div().into_any_element();
            };
            let entity_for_btn = entity.clone();
            let target = store.clone();
            let bid = block_id.to_owned();
            let act = action_id.clone();
            let submit_selector = format!("pui-inbtn-{action_id}");
            div()
                .flex()
                .items_center()
                .gap_2()
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .px_2()
                        .py(px(4.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.hover))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(Input::new(entity).appearance(false)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("pui-inbtn-{block_id}-{uid}")))
                        .debug_selector(move || submit_selector)
                        .flex_none()
                        .px_3()
                        .py(px(6.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.fg))
                        .text_color(rgb(theme.pane))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .active(|b| b.opacity(0.78))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| {
                            let val = entity_for_btn.read(cx).value().to_string();
                            entity_for_btn.update(cx, |i, cx| i.set_value("", window, cx));
                            target.update(cx, |s, _| {
                                s.plugin_block_action(
                                    &bid,
                                    &act,
                                    json!({"value": val, "submit": true}),
                                );
                            });
                        })
                        .child(submit_label),
                )
                .into_any_element()
        }
        "checkbox" => {
            let action_id = node["id"].as_str().unwrap_or("check").to_owned();
            let label = node["label"].as_str().unwrap_or_default().to_owned();
            let checked = node["checked"].as_bool().unwrap_or(false);
            let target = store.clone();
            let bid = block_id.to_owned();
            let next = !checked;
            let checkbox_selector = format!("pui-chk-{action_id}");
            div()
                .id(SharedString::from(format!("pui-chk-{block_id}-{uid}")))
                .debug_selector(move || checkbox_selector)
                .flex()
                .items_center()
                .gap(px(9.))
                .px_2()
                .py(px(6.))
                .rounded(px(crate::theme::radius::MD))
                .cursor_pointer()
                .hover(|b| b.bg(rgb(theme.hover)))
                .active(|b| b.opacity(0.8))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    target.update(cx, |s, _| {
                        s.plugin_block_action(&bid, &action_id, json!({"checked": next}));
                    });
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_none()
                        .w(px(16.))
                        .h(px(16.))
                        .rounded(px(crate::theme::radius::SM))
                        .border_1()
                        .border_color(rgb(if checked { theme.fg } else { theme.line }))
                        .bg(rgb(if checked { theme.fg } else { theme.pane }))
                        .text_size(px(11.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(theme.pane))
                        .child(if checked { "✓" } else { "" }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .text_color(rgb(if checked { theme.mut_ } else { theme.fg }))
                        .child(label),
                )
                .into_any_element()
        }
        "select" => {
            let action_id = node["id"].as_str().unwrap_or("select").to_owned();
            let current = node["value"].as_str().unwrap_or_default().to_owned();
            let opts: Vec<_> = node["options"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(i, opt)| {
                    let lbl = opt["label"].as_str().unwrap_or_default().to_owned();
                    let val = opt["value"].as_str().unwrap_or_default().to_owned();
                    let active = val == current;
                    let target = store.clone();
                    let bid = block_id.to_owned();
                    let act = action_id.clone();
                    div()
                        .debug_selector(move || format!("pui-opt-{i}"))
                        .id(SharedString::from(format!("pui-sel-{block_id}-{uid}-{i}")))
                        // `flex_auto` deixa a opção quebrar de linha; o texto é filho direto de um
                        // bloco (não de um flex) para o `text_ellipsis` receber largura definida.
                        .flex_auto()
                        .min_w_0()
                        .max_w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_center()
                        .px_2()
                        .py(px(5.))
                        .rounded(px(crate::theme::radius::MD))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .when(active, |b| {
                            b.bg(rgb(theme.raise))
                                .text_color(rgb(theme.fg))
                                .font_weight(FontWeight::MEDIUM)
                        })
                        .when(!active, |b| {
                            b.text_color(rgb(theme.mut_))
                                .hover(|b| b.text_color(rgb(theme.fg)))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            target.update(cx, |s, _| {
                                s.plugin_block_action(&bid, &act, json!({"value": val}));
                            });
                        })
                        .child(lbl)
                })
                .collect();
            div()
                .flex()
                .flex_wrap()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .items_center()
                .gap(px(2.))
                .p(px(3.))
                .rounded(px(crate::theme::radius::MD))
                .bg(rgb(theme.hover))
                .border_1()
                .border_color(rgb(theme.line))
                .children(opts)
                .into_any_element()
        }
        "button" => {
            let action_id = node["id"].as_str().unwrap_or("click").to_owned();
            let label = node["label"].as_str().unwrap_or_default().to_owned();
            let variant = node["variant"].as_str().unwrap_or("secondary");
            let disabled = node["disabled"].as_bool().unwrap_or(false);
            let (bg, fg, border) = match variant {
                "primary" => (theme.acc, theme.pane, theme.acc),
                "danger" => (theme.bad, 0x000000, theme.bad),
                "ghost" => (theme.pane, theme.fg, theme.pane),
                _ => (theme.hover, theme.fg, theme.line),
            };
            let target = store.clone();
            let bid = block_id.to_owned();
            div()
                .id(SharedString::from(format!("pui-btn-{block_id}-{uid}")))
                .flex_none()
                .max_w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .px_3()
                .py(px(6.))
                .rounded(px(crate::theme::radius::MD))
                .bg(rgb(bg))
                .border_1()
                .border_color(rgb(border))
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(fg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(!disabled, |b| {
                    b.cursor_pointer()
                        .active(|b| b.opacity(0.78))
                        .on_click(move |_, _, cx| {
                            target.update(cx, |s, _| {
                                s.plugin_block_action(&bid, &action_id, Value::Null);
                            });
                        })
                })
                .when(disabled, |b| b.opacity(0.45))
                .child(label)
                .into_any_element()
        }
        "list" => {
            let action_id = node["id"].as_str().unwrap_or("select").to_owned();
            let items: Vec<_> = node["items"]
                .as_array()
                .into_iter()
                .flatten()
                .take(MAX_PLUGIN_LIST_ITEMS)
                .enumerate()
                .map(|(i, item)| {
                    let item_id = item["id"].as_str().unwrap_or_default().to_owned();
                    let title = item["title"].as_str().unwrap_or_default().to_owned();
                    let sub = item["subtitle"].as_str().map(str::to_owned);
                    let badge = item["badge"].as_str().map(str::to_owned);
                    let target = store.clone();
                    let bid = block_id.to_owned();
                    let act = action_id.clone();
                    div()
                        .id(SharedString::from(format!("pui-li-{block_id}-{uid}-{i}")))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_3()
                        .py(px(9.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.hover))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .cursor_pointer()
                        .hover(|b| b.bg(rgb(theme.raise)))
                        .active(|b| b.opacity(0.8))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            target.update(cx, |s, _| {
                                s.plugin_block_action(&bid, &act, json!({"item_id": item_id}));
                            });
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(theme.fg))
                                        .child(title),
                                )
                                .children(sub.map(|s| {
                                    div()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .text_size(px(11.5))
                                        .text_color(rgb(theme.mut_))
                                        .child(s)
                                })),
                        )
                        .children(badge.map(|b| {
                            div()
                                .flex_none()
                                .max_w(px(120.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .px(px(8.))
                                .py(px(2.))
                                .rounded_full()
                                .bg(rgb(theme.raise))
                                .text_size(px(10.5))
                                .text_color(rgb(theme.acc))
                                .child(b)
                        }))
                })
                .collect();
            div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .gap(px(6.))
                .children(items)
                .into_any_element()
        }
        "table" => {
            let cols: Vec<(String, String)> = node["columns"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| {
                    (
                        c["key"].as_str().unwrap_or_default().to_owned(),
                        c["label"].as_str().unwrap_or_default().to_owned(),
                    )
                })
                .collect();
            let header = div()
                .flex()
                .px_3()
                .py_2()
                .bg(rgb(theme.hover))
                .border_b_1()
                .border_color(rgb(theme.line))
                .children(cols.iter().map(|(_, label)| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.mut_))
                        .child(label.clone())
                }));
            let rows: Vec<_> = node["rows"]
                .as_array()
                .into_iter()
                .flatten()
                .take(MAX_PLUGIN_LIST_ITEMS)
                .map(|r| {
                    div()
                        .flex()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(rgb(theme.line))
                        .children(cols.iter().map(|(key, _)| {
                            let v = r["cells"][key].as_str().unwrap_or_default().to_owned();
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(12.))
                                .child(v)
                        }))
                })
                .collect();
            div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .rounded(px(crate::theme::radius::MD))
                .border_1()
                .border_color(rgb(theme.line))
                .overflow_hidden()
                .child(header)
                .children(rows)
                .into_any_element()
        }
        "progress" => {
            let label = node["label"].as_str().unwrap_or_default().to_owned();
            let value = node["value"].as_f64().unwrap_or(0.0);
            let max = node["max"].as_f64().unwrap_or(100.0).max(0.0001);
            let pct = ((value / max) as f32).clamp(0.0, 1.0);
            let tone = node["tone"].as_str().unwrap_or("accent");
            let (fg, _) = tone_colors(tone, theme);
            div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .gap(px(5.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .min_w_0()
                        .text_size(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(rgb(theme.fg))
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(rgb(theme.mut_))
                                .child(format!("{:.0}%", pct * 100.0)),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(6.))
                        .rounded_full()
                        .bg(rgb(theme.line))
                        .overflow_hidden()
                        .child(div().h_full().w(relative(pct)).rounded_full().bg(rgb(fg))),
                )
                .into_any_element()
        }
        "split" => {
            let horizontal = !matches!(node["direction"].as_str(), Some("vertical"));
            let ratio = node["ratio"].as_f64().unwrap_or(0.5).clamp(0.0, 1.0) as f32;
            let first = node
                .get("first")
                .map(|child| render_node(child, block_id, inputs, store, theme, seq, depth + 1));
            let second = node
                .get("second")
                .map(|child| render_node(child, block_id, inputs, store, theme, seq, depth + 1));
            let container = if horizontal {
                div()
                    .flex()
                    .flex_row()
                    .w_full()
                    .h_full()
                    .min_w_0()
                    .min_h_0()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .h_full()
                    .min_w_0()
                    .min_h_0()
            };
            let mut first_pane = div()
                .debug_selector(|| "pui-split-first".to_owned())
                .flex()
                .flex_grow(ratio)
                .min_w_0()
                .min_h_0();
            if horizontal {
                first_pane = first_pane.flex_basis(px(0.0));
            }
            let mut second_pane = div()
                .debug_selector(|| "pui-split-second".to_owned())
                .flex()
                .flex_grow(1.0 - ratio)
                .min_w_0()
                .min_h_0();
            if horizontal {
                second_pane = second_pane.flex_basis(px(0.0));
            }
            container
                .child(first_pane.children(first))
                .child(second_pane.children(second))
                .into_any_element()
        }
        "chart" => render_chart(node, theme),
        "divider" => div()
            .w_full()
            .h(px(1.))
            .bg(rgb(theme.line))
            .into_any_element(),
        "empty_state" => {
            let title = node["title"].as_str().unwrap_or_default().to_owned();
            let desc = node["description"].as_str().unwrap_or_default().to_owned();
            let action = node["action_id"]
                .as_str()
                .zip(node["action_label"].as_str())
                .map(|(aid, lbl)| {
                    let aid = aid.to_owned();
                    let lbl = lbl.to_owned();
                    let target = store.clone();
                    let bid = block_id.to_owned();
                    div()
                        .id(SharedString::from(format!("pui-emp-{block_id}-{uid}")))
                        .mt_2()
                        .px_3()
                        .py(px(6.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(theme.hover))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .hover(|b| b.bg(rgb(theme.raise)))
                        .active(|b| b.opacity(0.8))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            target
                                .update(cx, |s, _| s.plugin_block_action(&bid, &aid, Value::Null));
                        })
                        .child(lbl)
                });
            div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .items_center()
                .justify_center()
                .gap_2()
                .py_8()
                .px_4()
                .rounded(px(crate::theme::radius::LG))
                .bg(rgb(theme.hover))
                .border_1()
                .border_color(rgb(theme.line))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(
                    div()
                        .max_w(px(420.))
                        .text_center()
                        .text_size(px(12.))
                        .text_color(rgb(theme.mut_))
                        .child(desc),
                )
                .children(action)
                .into_any_element()
        }
        // Nó que o Flux não conhece aparece como aviso em vez de sumir calado.
        other => div()
            .text_size(px(11.5))
            .text_color(rgb(theme.warn))
            .child(trf!(
                "Componente desconhecido: {other}",
                "Unknown component: {other}"
            ))
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::DARK;

    #[core::prelude::v1::test]
    fn resolves_theme_tokens_and_hex_colors() {
        assert_eq!(resolve_color("acc", DARK), Some((DARK.acc << 8) | 0xff));
        assert_eq!(resolve_color("#112233", DARK), Some(0x112233ff));
        assert_eq!(resolve_color("#11223380", DARK), Some(0x11223380));
        assert_eq!(resolve_color("invalido", DARK), None);
    }

    #[core::prelude::v1::test]
    fn collect_input_specs_walks_split_and_dedups() {
        let tree = json!({
            "type": "split",
            "direction": "vertical",
            "ratio": 0.4,
            "first": {
                "type": "vstack",
                "children": [
                    {"type": "input", "id": "busca", "placeholder": "Buscar", "value": "x"}
                ]
            },
            "second": {
                "type": "scroll",
                "child": {
                    "type": "box",
                    "children": [
                        {"type": "input", "id": "busca"},
                        {"type": "input", "id": "nota", "value": "y"}
                    ]
                }
            }
        });
        let mut specs = Vec::new();
        collect_input_specs(&tree, "blk", &mut specs);
        let keys: Vec<_> = specs.iter().map(|spec| spec.key.as_str()).collect();
        assert_eq!(keys, vec!["blk:busca", "blk:nota"]);
        assert_eq!(specs[0].placeholder, "Buscar");
        assert_eq!(specs[0].initial_value, "x");
        assert_eq!(specs[1].initial_value, "y");
    }

    #[core::prelude::v1::test]
    fn chart_parses_series_point_and_scalar_shapes() {
        let data = parse_chart_data(
            &json!({
                "type": "chart",
                "kind": "line",
                "series": [
                    {
                        "name": "CPU",
                        "color": "acc",
                        "values": [
                            {"label": "09h", "value": 10},
                            {"label": "10h", "value": 30}
                        ]
                    },
                    {"name": "RAM", "values": [5, 15]}
                ]
            }),
            DARK,
        );
        assert_eq!(data.labels, vec!["09h", "10h"]);
        assert_eq!(data.series.len(), 2);
        assert_eq!(data.series[0].name.as_deref(), Some("CPU"));
        assert_eq!(data.series[0].color, Some((DARK.acc << 8) | 0xff));
        assert_eq!(
            data.series[1]
                .points
                .iter()
                .map(|point| point.value)
                .collect::<Vec<_>>(),
            vec![5.0, 15.0]
        );
        assert_eq!(chart_range(&data.series), (0.0, 30.0));

        let flat = parse_chart_data(
            &json!({
                "type": "chart",
                "series": [
                    {"label": "A", "value": 2},
                    {"label": "B", "value": 4}
                ]
            }),
            DARK,
        );
        assert_eq!(flat.labels, vec!["A", "B"]);
        assert_eq!(flat.series.len(), 1);
        assert_eq!(
            flat.series[0]
                .points
                .iter()
                .map(|point| point.value)
                .collect::<Vec<_>>(),
            vec![2.0, 4.0]
        );

        let scalars = parse_chart_data(&json!({"type": "chart", "series": [1, 2, 3]}), DARK);
        assert_eq!(scalars.series.len(), 1);
        assert_eq!(scalars.series[0].points.len(), 3);

        let empty = parse_chart_data(&json!({"type": "chart", "series": "invalido"}), DARK);
        assert!(empty.series.is_empty());
        assert!(empty.labels.is_empty());
    }
}

#[cfg(test)]
mod layout_tests {
    use std::collections::HashMap;

    use gpui_kit::{
        AppContext, Context, Entity, IntoElement, Modifiers, ParentElement, Render, Styled,
        Subscription, Window,
        component::input::{InputEvent, InputState},
        div, px,
    };
    use serde_json::{Value, json};

    use crate::state::Store;

    struct Panel(Entity<Store>);

    impl Render for Panel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let options: Vec<_> = (0..5)
                .map(|i| json!({"label": format!("projeto-numero-{i}"), "value": i.to_string()}))
                .collect();
            div().w(px(320.)).child(super::plugin_slot_view(
                "pulse",
                flux_protocol::SlotKind::Sidebar,
                &json!({"type": "select", "id": "ws", "value": "0", "options": options}),
                &HashMap::new(),
                &self.0,
                crate::theme::DARK,
            ))
        }
    }

    struct SlotPanel {
        store: Entity<Store>,
        root: Value,
        inputs: HashMap<String, (Entity<InputState>, Subscription)>,
        size: Option<(f32, f32)>,
    }

    impl Render for SlotPanel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mut container = div().w(px(self.size.map(|size| size.0).unwrap_or(320.0)));
            if let Some((_, height)) = self.size {
                container = container.h(px(height));
            }
            container.child(super::plugin_slot_view(
                "pulse",
                flux_protocol::SlotKind::Sidebar,
                &self.root,
                &self.inputs,
                &self.store,
                crate::theme::DARK,
            ))
        }
    }

    fn sent_slot_action(store: &Entity<Store>, cx: &mut gpui::VisualTestContext) -> Value {
        let sent = store.read_with(cx, |store, _| store.take_sent_messages());
        sent.into_iter()
            .find(|message| message["method"] == "plugin.slot_action")
            .expect("ação do slot enviada")
    }

    /// Com muitas opções o `select` quebra em linhas em vez de espremer e cortar os rótulos.
    #[gpui::test]
    fn select_options_wrap_instead_of_being_clipped(cx: &mut gpui::TestAppContext) {
        let store = cx.new(Store::new);
        let (_, cx) = cx.add_window_view(|_, _| Panel(store));
        cx.run_until_parked();
        let names = [
            "pui-opt-0",
            "pui-opt-1",
            "pui-opt-2",
            "pui-opt-3",
            "pui-opt-4",
        ];
        let bounds: Vec<_> = names
            .into_iter()
            .map(|n| cx.debug_bounds(n).expect("opção renderizada"))
            .collect();
        for b in &bounds {
            println!("opção {b:?}");
            assert!(b.right() <= px(320.), "opção além da largura: {b:?}");
            assert!(b.size.width >= px(100.), "rótulo espremido: {b:?}");
        }
        assert!(bounds[4].origin.y > bounds[0].origin.y, "não quebrou linha");
    }

    #[gpui::test]
    fn select_click_sends_selected_value(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let store = cx.new(Store::new);
        let (_, cx) = cx.add_window_view(|_, _| SlotPanel {
            store: store.clone(),
            inputs: HashMap::new(),
            root: json!({
                "type": "select",
                "id": "ws",
                "value": "a",
                "options": [
                    {"label": "A", "value": "a"},
                    {"label": "B", "value": "b"}
                ]
            }),
            size: None,
        });
        cx.run_until_parked();
        let option = cx.debug_bounds("pui-opt-1").expect("opção renderizada");
        cx.simulate_click(option.center(), Modifiers::default());
        cx.run_until_parked();
        let action = sent_slot_action(&store, cx);
        assert_eq!(action["params"]["action_id"], "ws");
        assert_eq!(action["params"]["payload"], json!({"value": "b"}));
    }

    #[gpui::test]
    fn checkbox_click_sends_toggled_value(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let store = cx.new(Store::new);
        let (_, cx) = cx.add_window_view(|_, _| SlotPanel {
            store: store.clone(),
            inputs: HashMap::new(),
            root: json!({
                "type": "checkbox",
                "id": "ativo",
                "label": "Ativo",
                "checked": false
            }),
            size: None,
        });
        cx.run_until_parked();
        let checkbox = cx
            .debug_bounds("pui-chk-ativo")
            .expect("checkbox renderizado");
        cx.simulate_click(checkbox.center(), Modifiers::default());
        cx.run_until_parked();
        let action = sent_slot_action(&store, cx);
        assert_eq!(action["params"]["action_id"], "ativo");
        assert_eq!(action["params"]["payload"], json!({"checked": true}));
    }

    #[gpui::test]
    fn input_submit_sends_value_and_clears_field(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let store = cx.new(Store::new);
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Buscar")
                    .default_value("abc")
            });
            let subscription = cx.subscribe_in(&input, window, |_, _, _: &InputEvent, _, _| {});
            let mut inputs = HashMap::new();
            inputs.insert(
                super::plugin_input_key("slot:pulse:sidebar", "busca"),
                (input, subscription),
            );
            SlotPanel {
                store,
                inputs,
                root: json!({"type": "input", "id": "busca", "value": "abc"}),
                size: None,
            }
        });
        cx.run_until_parked();
        let store = view.read_with(cx, |panel, _| panel.store.clone());
        let input = view.read_with(cx, |panel, _| {
            panel.inputs["slot:pulse:sidebar:busca"].0.clone()
        });
        let button = cx.debug_bounds("pui-inbtn-busca").expect("botão de enviar");
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        let action = sent_slot_action(&store, cx);
        assert_eq!(action["params"]["action_id"], "busca");
        assert_eq!(
            action["params"]["payload"],
            json!({"value": "abc", "submit": true})
        );
        assert_eq!(
            input.read_with(cx, |input, _| input.value().to_string()),
            ""
        );
    }

    #[gpui::test]
    fn bar_chart_bars_scale_with_values(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let store = cx.new(Store::new);
        let (_, cx) = cx.add_window_view(|_, _| SlotPanel {
            store,
            inputs: HashMap::new(),
            root: json!({
                "type": "chart",
                "kind": "bar",
                "height": 160,
                "series": [
                    {"label": "A", "value": 10},
                    {"label": "B", "value": 20}
                ]
            }),
            size: Some((320.0, 200.0)),
        });
        cx.run_until_parked();
        let chart = cx.debug_bounds("pui-chart").expect("chart renderizado");
        assert!(
            (f32::from(chart.size.height) - 160.0).abs() < 1.0,
            "altura do chart: {:?}",
            chart.size.height
        );
        let bar_a = cx
            .debug_bounds("pui-chart-bar-0-0")
            .expect("barra A renderizada");
        let bar_b = cx
            .debug_bounds("pui-chart-bar-0-1")
            .expect("barra B renderizada");
        let ratio = f32::from(bar_a.size.height) / f32::from(bar_b.size.height);
        assert!(
            (ratio - 0.5).abs() < 0.08,
            "barra A deveria ter metade da B: {ratio}"
        );
        let bottom_a = f32::from(bar_a.origin.y + bar_a.size.height);
        let bottom_b = f32::from(bar_b.origin.y + bar_b.size.height);
        assert!((bottom_a - bottom_b).abs() < 1.0, "barras desalinhadas");
        assert!(bar_a.origin.x < bar_b.origin.x, "barras sobrepostas");
    }

    #[gpui::test]
    fn line_chart_renders_plot_with_requested_height(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let store = cx.new(Store::new);
        let (_, cx) = cx.add_window_view(|_, _| SlotPanel {
            store,
            inputs: HashMap::new(),
            root: json!({
                "type": "chart",
                "kind": "line",
                "height": 180,
                "labels": ["a", "b", "c"],
                "series": [
                    {"name": "x", "color": "acc", "values": [1, 4, 2]},
                    {"name": "y", "color": "ok", "values": [3, 1, 5]}
                ]
            }),
            size: Some((320.0, 220.0)),
        });
        cx.run_until_parked();
        let chart = cx.debug_bounds("pui-chart").expect("chart renderizado");
        assert!(
            (f32::from(chart.size.height) - 180.0).abs() < 1.0,
            "altura do chart: {:?}",
            chart.size.height
        );
        let plot = cx
            .debug_bounds("pui-chart-plot")
            .expect("área do gráfico renderizada");
        assert!(plot.size.width > px(200.0));
        assert!(plot.size.height > px(60.0));
        assert!(cx.debug_bounds("pui-chart-bar-0-0").is_none());
    }

    #[gpui::test]
    fn split_horizontal_respects_ratio(cx: &mut gpui::TestAppContext) {
        let store = cx.new(Store::new);
        let (_, cx) = cx.add_window_view(|_, _| SlotPanel {
            store,
            inputs: HashMap::new(),
            root: json!({
                "type": "split",
                "direction": "horizontal",
                "ratio": 0.25,
                "first": {"type": "box"},
                "second": {"type": "box"}
            }),
            size: Some((300.0, 200.0)),
        });
        cx.run_until_parked();
        let first = cx.debug_bounds("pui-split-first").expect("primeiro lado");
        let second = cx.debug_bounds("pui-split-second").expect("segundo lado");
        let total = f32::from(first.size.width + second.size.width);
        let ratio = f32::from(first.size.width) / total;
        assert!(
            (ratio - 0.25).abs() < 0.02,
            "razão horizontal: {ratio} ({first:?} / {second:?})"
        );
        assert!(first.origin.x < second.origin.x);
        assert!((f32::from(first.size.height) - 200.0).abs() < 1.0);
    }

    #[gpui::test]
    fn split_vertical_respects_ratio(cx: &mut gpui::TestAppContext) {
        let store = cx.new(Store::new);
        let (_, cx) = cx.add_window_view(|_, _| SlotPanel {
            store,
            inputs: HashMap::new(),
            root: json!({
                "type": "split",
                "direction": "vertical",
                "ratio": 0.25,
                "first": {"type": "box"},
                "second": {"type": "box"}
            }),
            size: Some((300.0, 200.0)),
        });
        cx.run_until_parked();
        let first = cx.debug_bounds("pui-split-first").expect("primeiro lado");
        let second = cx.debug_bounds("pui-split-second").expect("segundo lado");
        let total = f32::from(first.size.height + second.size.height);
        let ratio = f32::from(first.size.height) / total;
        assert!(
            (ratio - 0.25).abs() < 0.02,
            "razão vertical: {ratio} ({first:?} / {second:?})"
        );
        assert!(first.origin.y < second.origin.y);
    }
}
