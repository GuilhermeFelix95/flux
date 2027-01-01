//! Conferência de plugins, usada pela instalação (daemon) e por `flux plugin test` (CLI).

use std::collections::HashSet;

use serde_json::Value;

use crate::{tr, trf};

pub const MAX_PLUGIN_NODES: usize = 600;
pub const MAX_PLUGIN_LIST_ITEMS: usize = 200;
const MAX_PLUGIN_DEPTH: usize = 24;
const MAX_UI_BYTES: usize = 512 * 1024;

pub const PLUGIN_NODE_TYPES: [&str; 20] = [
    "box",
    "vstack",
    "hstack",
    "scroll",
    "text",
    "markdown",
    "code",
    "diff",
    "badge",
    "button",
    "input",
    "checkbox",
    "select",
    "list",
    "table",
    "progress",
    "split",
    "chart",
    "divider",
    "empty_state",
];

const EVENTS: [&str; 4] = [
    "workspace.updated",
    "acp.turn_completed",
    "terminal.state_changed",
    "focus.changed",
];

/// `errors` impedem a instalação; `warnings` só avisam.
#[derive(Debug, Default)]
pub struct PluginReport {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl PluginReport {
    fn unknown_keys(&mut self, place: &str, value: &Value, known: &[&str]) {
        for key in value.as_object().into_iter().flat_map(|o| o.keys()) {
            if !known.contains(&key.as_str()) {
                self.warnings.push(trf!(
                    "{place}: campo `{key}` desconhecido, será ignorado",
                    "{place}: unknown field `{key}`, it will be ignored"
                ));
            }
        }
    }

    fn one_of(&mut self, place: &str, value: &Value, key: &str, allowed: &[&str]) {
        let Some(found) = value.get(key) else { return };
        if !found.as_str().is_some_and(|s| allowed.contains(&s)) {
            let options = allowed.join(", ");
            self.errors.push(trf!(
                "{place}: `{key}` = {found} inválido (use {options})",
                "{place}: invalid `{key}` = {found} (use {options})"
            ));
        }
    }
}

fn entries<'a>(contributes: &'a Value, name: &str) -> &'a [Value] {
    contributes[name].as_array().map_or(&[], Vec::as_slice)
}

/// Confere o `plugin.toml` já convertido para JSON.
pub fn check_manifest(manifest: &Value) -> PluginReport {
    let mut report = PluginReport::default();
    report.unknown_keys(
        "plugin.toml",
        manifest,
        &[
            "id",
            "name",
            "version",
            "description",
            "command",
            "contributes",
        ],
    );
    let contributes = &manifest["contributes"];
    let sections: [(&str, &[&str]); 8] = [
        ("commands", &["id", "title"]),
        (
            "blocks",
            &[
                "id", "title", "kind", "place", "size", "anchor", "width", "height", "open",
            ],
        ),
        ("themes", &["id", "name", "path"]),
        ("slots", &["id", "slot", "title", "width", "height"]),
        ("keybindings", &["keys", "command", "block"]),
        ("status_items", &["id"]),
        ("instructions", &["path"]),
        ("events", &[]),
    ];
    let names: Vec<&str> = sections.iter().map(|(name, _)| *name).collect();
    report.unknown_keys("contributes", contributes, &names);
    for (section, fields) in sections {
        if section == "events" {
            continue;
        }
        let mut seen = HashSet::new();
        for entry in entries(contributes, section) {
            let place = format!("contributes.{section}");
            report.unknown_keys(&place, entry, fields);
            if let Some(id) = entry["id"].as_str()
                && !seen.insert(id)
            {
                report.errors.push(trf!(
                    "{place}: identificador `{id}` repetido",
                    "{place}: duplicated identifier `{id}`"
                ));
            }
        }
    }
    for block in entries(contributes, "blocks") {
        let place = "contributes.blocks";
        report.one_of(place, block, "kind", &["ui", "tui"]);
        report.one_of(
            place,
            block,
            "place",
            &["tab", "left", "right", "bottom", "float"],
        );
        report.one_of(place, block, "open", &["manual", "startup"]);
        report.one_of(
            place,
            block,
            "anchor",
            &[
                "top-right",
                "top-left",
                "bottom-right",
                "bottom-left",
                "center",
            ],
        );
    }
    for event in entries(contributes, "events") {
        if !event.as_str().is_some_and(|e| EVENTS.contains(&e)) {
            report.warnings.push(trf!(
                "evento {event} não existe e nunca será enviado",
                "event {event} does not exist and will never be sent"
            ));
        }
    }
    let known =
        |section: &str, id: &str| entries(contributes, section).iter().any(|e| e["id"] == id);
    for binding in entries(contributes, "keybindings") {
        for (key, section) in [("command", "commands"), ("block", "blocks")] {
            if let Some(target) = binding[key].as_str()
                && !known(section, target)
            {
                report.warnings.push(trf!(
                    "atalho aponta para `{target}`, que não foi declarado",
                    "shortcut points to `{target}`, which is not declared"
                ));
            }
        }
    }
    report
}

/// Problemas de uma árvore `UiNode`, sem repetir mensagens.
pub fn check_ui_tree(root: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let mut nodes = 0;
    check_node(root, 0, &mut nodes, &mut problems);
    if nodes > MAX_PLUGIN_NODES {
        problems.push(trf!(
            "árvore com {nodes} nós: o Flux desenha só os primeiros {MAX_PLUGIN_NODES}",
            "tree with {nodes} nodes: Flux only draws the first {MAX_PLUGIN_NODES}"
        ));
    }
    if root.to_string().len() > MAX_UI_BYTES {
        problems.push(tr!("árvore maior que 512 KiB", "tree larger than 512 KiB").into());
    }
    let mut seen = HashSet::new();
    problems.retain(|p| seen.insert(p.clone()));
    problems
}

fn check_node(node: &Value, depth: usize, nodes: &mut usize, problems: &mut Vec<String>) {
    *nodes += 1;
    if depth > MAX_PLUGIN_DEPTH {
        problems.push(trf!(
            "mais de {MAX_PLUGIN_DEPTH} níveis de nós",
            "more than {MAX_PLUGIN_DEPTH} levels of nodes"
        ));
        return;
    }
    let kind = node["type"].as_str().unwrap_or_default();
    if !PLUGIN_NODE_TYPES.contains(&kind) {
        problems.push(trf!(
            "tipo de nó desconhecido: `{kind}`",
            "unknown node type: `{kind}`"
        ));
        return;
    }
    if matches!(kind, "button" | "input" | "checkbox" | "select" | "list")
        && node["id"].as_str().is_none_or(str::is_empty)
    {
        problems.push(trf!("`{kind}` sem `id`", "`{kind}` without `id`"));
    }
    for (list, owner) in [("items", "list"), ("rows", "table")] {
        if kind == owner
            && node[list]
                .as_array()
                .is_some_and(|a| a.len() > MAX_PLUGIN_LIST_ITEMS)
        {
            problems.push(trf!(
                "`{kind}` com mais de {MAX_PLUGIN_LIST_ITEMS} itens: o resto não aparece",
                "`{kind}` with more than {MAX_PLUGIN_LIST_ITEMS} items: the rest is not shown"
            ));
        }
    }
    let children: Vec<&Value> = match kind {
        "box" | "vstack" | "hstack" => match node["children"].as_array() {
            Some(children) => children.iter().collect(),
            None => {
                problems.push(trf!(
                    "`{kind}` sem `children`",
                    "`{kind}` without `children`"
                ));
                Vec::new()
            }
        },
        "scroll" => node.get("child").into_iter().collect(),
        "split" => [node.get("first"), node.get("second")]
            .into_iter()
            .flatten()
            .collect(),
        _ => Vec::new(),
    };
    if (kind == "scroll" && children.is_empty()) || (kind == "split" && children.len() < 2) {
        problems.push(trf!(
            "`{kind}` sem o conteúdo obrigatório",
            "`{kind}` without its required content"
        ));
    }
    for child in children {
        check_node(child, depth + 1, nodes, problems);
    }
}

fn luminance(hex: &str) -> Option<f32> {
    let hex = hex.strip_prefix('#').filter(|h| h.len() == 6)?;
    let rgb = u32::from_str_radix(hex, 16).ok()?;
    let channel = |shift: u32| {
        let c = ((rgb >> shift) & 0xff) as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    Some(0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0))
}

/// Avisos de legibilidade de um tema (contraste WCAG entre texto e fundo).
pub fn check_theme_contrast(name: &str, theme: &Value) -> Vec<String> {
    let mut warnings = Vec::new();
    for (text, background, minimum) in
        [("fg", "bg", 4.5), ("fg", "pane", 4.5), ("mut", "pane", 3.0)]
    {
        let color = |key: &str| theme[key].as_str().and_then(luminance);
        let (Some(a), Some(b)) = (color(text), color(background)) else {
            continue;
        };
        let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
        if ratio < minimum {
            warnings.push(trf!(
                "tema {name}: contraste baixo entre `{text}` e `{background}` ({ratio:.1}, mínimo {minimum})",
                "theme {name}: low contrast between `{text}` and `{background}` ({ratio:.1}, minimum {minimum})"
            ));
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn manifest_rejects_bad_values_and_warns_about_ignored_fields() {
        let report = check_manifest(&json!({
            "id": "a", "name": "A", "autor": "x",
            "contributes": {
                "blocks": [
                    {"id": "p", "title": "P", "place": "direita"},
                    {"id": "p", "title": "Q"}
                ],
                "keybindings": [{"keys": "ctrl+alt+p", "block": "outro"}]
            }
        }));
        assert_eq!(report.errors.len(), 2, "{report:?}");
        assert_eq!(report.warnings.len(), 2, "{report:?}");
    }

    #[test]
    fn ui_tree_reports_what_the_renderer_would_hide() {
        let problems = check_ui_tree(&json!({"type": "vstack", "children": [
            {"type": "card"},
            {"type": "button", "label": "sem id"},
            {"type": "text", "value": "ok"}
        ]}));
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn theme_contrast_only_warns_when_text_is_unreadable() {
        let good = json!({"fg": "#ffffff", "bg": "#000000", "pane": "#111111", "mut": "#aaaaaa"});
        assert!(check_theme_contrast("a", &good).is_empty());
        let bad = json!({"fg": "#777777", "bg": "#888888"});
        assert_eq!(check_theme_contrast("b", &bad).len(), 1);
    }
}
