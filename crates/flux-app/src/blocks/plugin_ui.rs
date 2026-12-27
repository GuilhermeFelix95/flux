//! Renderizador recursivo nativo GPUI para a árvore `UiNode` v1 do Block SDK (LPP).

use std::collections::HashMap;

use flux_protocol::{PluginBlockInstance, PluginState};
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
const MAX_PLUGIN_NODES: usize = 600;
const MAX_PLUGIN_LIST_ITEMS: usize = 200;
const MAX_PLUGIN_DIFF_LINES: usize = 150;
const MAX_PLUGIN_CODE_BYTES: usize = 32 * 1024;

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
        "accent" => (theme.acc, if theme.dark { 0x7dd3fc20 } else { 0x0284c71c }),
        "success" => (theme.ok, if theme.dark { 0x34d39920 } else { 0x16a34a1c }),
        "warning" => (theme.warn, if theme.dark { 0xfbbf2420 } else { 0xd977061c }),
        "danger" => (theme.bad, if theme.dark { 0xf8717120 } else { 0xdc26261c }),
        _ => (theme.mut_, if theme.dark { 0xffffff12 } else { 0x00000010 }),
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
        _ => {}
    }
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
                    .child(format!(
                        "Plugin `{}` encerrou inesperadamente",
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
                    .rounded(px(8.))
                    .bg(rgb(theme.acc))
                    .text_color(rgb(0x000000))
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(12.5))
                    .cursor_pointer()
                    .active(|b| b.opacity(0.8))
                    .on_click(move |_, _, cx| target.update(cx, |s, _| s.plugin_restart(&pid)))
                    .child("Reiniciar plugin"),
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
            .child("Carregando bloco do plugin…")
            .into_any_element();
    };

    let mut seq = 0usize;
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
        .child(render_node(
            root, &block.id, inputs, store, theme, &mut seq, 0,
        ))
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
                .rounded(px(8.))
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
            let add_bg = if theme.dark { 0x34d39916 } else { 0x16a34a14 };
            let del_bg = if theme.dark { 0xf8717118 } else { 0xdc262614 };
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
                .rounded(px(8.))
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
            let submit_label = node["submit_label"].as_str().unwrap_or("Enviar").to_owned();
            let key = plugin_input_key(block_id, &action_id);
            let Some((entity, _)) = inputs.get(&key) else {
                return div().into_any_element();
            };
            let entity_for_btn = entity.clone();
            let target = store.clone();
            let bid = block_id.to_owned();
            let act = action_id.clone();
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
                        .rounded(px(8.))
                        .bg(rgb(theme.hover))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(Input::new(entity).appearance(false)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("pui-inbtn-{block_id}-{uid}")))
                        .flex_none()
                        .px_3()
                        .py(px(6.))
                        .rounded(px(8.))
                        .bg(rgb(theme.acc))
                        .text_color(rgb(0x000000))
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
            div()
                .id(SharedString::from(format!("pui-chk-{block_id}-{uid}")))
                .flex()
                .items_center()
                .gap(px(9.))
                .px_2()
                .py(px(6.))
                .rounded(px(8.))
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
                        .rounded(px(5.))
                        .border_1()
                        .border_color(rgb(if checked { theme.acc } else { theme.line }))
                        .bg(rgb(if checked { theme.acc } else { theme.pane }))
                        .text_size(px(11.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0x000000))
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
                        .rounded(px(6.))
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
                .rounded(px(8.))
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
                "primary" => (theme.acc, 0x000000, theme.acc),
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
                .rounded(px(8.))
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
                        .rounded(px(8.))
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
                .rounded(px(8.))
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
                        .rounded(px(8.))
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
                .rounded(px(10.))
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
        _ => div().into_any_element(),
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
}

#[cfg(test)]
mod layout_tests {
    use std::collections::HashMap;

    use gpui_kit::{
        AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, px,
    };
    use serde_json::json;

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
}
