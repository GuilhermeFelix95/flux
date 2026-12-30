//! Chips de menções `@`: tokens atômicos no composer e elementos na mensagem enviada.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use flux_protocol::{ChatAttachment, ChatCommand, PluginInfo, Project, Provider};
use gpui_kit::component::input::{
    InlineToken, InlineTokenClickEvent, InlineTokenContext, InputContent, TextareaState,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::{
        attachments::image_chip_color,
        chat::{find_mention_ranges, mention_candidates, provider_icon},
    },
    components::icon,
    shell::Shell,
    theme::Theme,
};

/// Nomes (sem `@`) que viram chip: provedores conhecidos, comandos, skills, plugins e projetos.
#[derive(Default)]
pub struct Known {
    providers: HashSet<String>,
    commands: HashSet<String>,
    plugins: HashSet<(String, String)>,
    projects: HashMap<String, String>,
}

impl Known {
    pub fn new(
        providers: &[Provider],
        agent: &[ChatCommand],
        skills: &[ChatCommand],
        plugins: &[PluginInfo],
        projects: &[Project],
    ) -> Self {
        Self {
            providers: providers.iter().map(|p| p.id.clone()).collect(),
            commands: mention_candidates("", agent, skills)
                .into_iter()
                .map(|c| c.name)
                .collect(),
            plugins: plugins
                .iter()
                .map(|p| (p.id.clone(), p.dir.clone()))
                .collect(),
            projects: projects
                .iter()
                .map(|p| (p.id.clone(), p.name.clone()))
                .collect(),
        }
    }

    pub fn project_name(&self, id: &str) -> Option<String> {
        self.projects.get(id).cloned()
    }

    fn contains(&self, name: &str) -> bool {
        self.commands.contains(name)
            || name
                .split_once('/')
                .is_some_and(|(provider, _)| self.providers.contains(provider))
    }
}

/// Encontra tokens `[Imagem N]` (`N` inteiro positivo `1..=99`) dentro de `text`.
pub fn find_image_token_ranges(text: &str) -> Vec<Range<usize>> {
    const PREFIX: &str = "[Imagem ";
    let mut ranges = Vec::new();
    let mut pos = 0;
    while let Some(rel) = text[pos..].find(PREFIX) {
        let start = pos + rel;
        let num_start = start + PREFIX.len();
        let rest = &text[num_start..];
        if let Some(close_rel) = rest.find(']') {
            let num_str = &rest[..close_rel];
            if !num_str.is_empty()
                && num_str.bytes().all(|b| b.is_ascii_digit())
                && let Ok(n) = num_str.parse::<u32>()
                && (1..=99).contains(&n)
            {
                let end = num_start + close_rel + 1;
                ranges.push(start..end);
                pos = end;
                continue;
            }
        }
        pos = num_start;
    }
    ranges
}

/// Rótulo exibido dentro do chip para um token bruto (`@nome`, `[Imagem N]`, `$plugin`, `#projeto`).
/// Para projetos, prioriza sempre o nome confiável do catálogo `known.projects`.
fn token_label(raw: &str, known: &Known) -> String {
    if let Some((_, plugin)) = flux_protocol::plugin_mentions(raw).into_iter().next() {
        return plugin.name;
    }
    if let Some((_, project)) = flux_protocol::project_mentions(raw).into_iter().next() {
        let name = known
            .projects
            .get(&project.id)
            .cloned()
            .unwrap_or(project.name);
        return format!("#{name}");
    }
    if let Some(inner) = raw.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        inner.to_owned()
    } else if let Some(rest) = raw.strip_prefix('@') {
        rest.to_owned()
    } else {
        raw.to_owned()
    }
}

/// Verdadeiro se `label` é um chip de imagem (`"Imagem N"`).
fn is_image_label(label: &str) -> bool {
    label
        .strip_prefix("Imagem ")
        .and_then(|s| s.parse::<u32>().ok())
        .is_some_and(|n| (1..=99).contains(&n))
}

/// Intervalos `@nome` conhecidos e tokens `[Imagem N]` dentro de `text`, ordenados.
fn chip_ranges(text: &str, known: &Known) -> Vec<Range<usize>> {
    let mut ranges = find_mention_ranges(text);
    ranges.retain(|r| known.contains(&text[r.start + 1..r.end]));
    ranges.extend(find_image_token_ranges(text));
    ranges.extend(
        flux_protocol::plugin_mentions(text)
            .into_iter()
            .map(|(range, _)| range),
    );
    ranges.extend(
        flux_protocol::project_mentions(text)
            .into_iter()
            .map(|(range, _)| range),
    );
    ranges.sort_by_key(|r| r.start);
    ranges
}

/// Elemento visual do chip; `name` sem `@` nem colchetes. Modelos (`provedor/modelo`) são azuis,
/// `Imagem N` é ciano/azul suave e skills/comandos usam `theme.skill`.
pub fn chip(name: &str, theme: Theme) -> Div {
    let (color, icon_name) = if is_image_label(name) {
        (image_chip_color(theme), "image")
    } else if name.starts_with('#') {
        (theme.acc, "folder")
    } else if let Some((provider, _)) = name.split_once('/') {
        (theme.acc, provider_icon(provider))
    } else {
        (theme.skill, "cube")
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .px(px(6.))
        .rounded(px(6.))
        .bg(rgba((color << 8) | 0x21))
        .text_color(rgb(color))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(icon(icon_name, 12., color))
        .child(name.to_owned())
}

fn is_removable_token(raw: &str) -> bool {
    raw.starts_with("$[flux-plugin:") || raw.starts_with("#[flux-project:")
}

pub fn editor_chip(context: &InlineTokenContext, theme: Theme) -> Div {
    let chip = chip(context.token().label(), theme);
    if !is_removable_token(context.token().text()) {
        return chip;
    }
    chip.child(div().child("×"))
}

pub fn remove_plugin_on_click(
    event: &InlineTokenClickEvent,
    input: &Entity<TextareaState>,
    window: &mut Window,
    cx: &mut App,
) {
    if !is_removable_token(event.token().text())
        || event.click().position().x
            < event.bounds().origin.x + event.bounds().size.width - px(20.)
    {
        return;
    }
    let range = event.range();
    let token_text = event.token().text().to_string();
    input.update(cx, |input, cx| {
        let value = input.value().to_string();
        if value.get(range.clone()) == Some(token_text.as_str()) {
            input.set_selected_range(range, cx);
            input.replace_text_in_range(None, "", window, cx);
        }
    });
}

/// Recalcula os chips do campo. Um `@nome` digitado só vira chip depois de um espaço;
/// um chip já existente ou um token `[Imagem N]` vira chip imediatamente.
pub fn sync_chips<C: AppContext>(input: &Entity<TextareaState>, known: &Known, cx: &mut C) {
    input.update(cx, |input, cx| {
        let text = input.value().to_string();
        let existing: Vec<Range<usize>> = input.tokens().iter().map(|t| t.range()).collect();
        let mut content = InputContent::new(text.clone());
        for range in chip_ranges(&text, known) {
            let token_text = &text[range.clone()];
            let is_img = token_text.starts_with('[') && token_text.ends_with(']');
            let complete = is_img
                || is_removable_token(token_text)
                || text[range.end..].starts_with(char::is_whitespace);
            if !complete && !existing.contains(&range) {
                continue;
            }
            let owned = token_text.to_owned();
            let label = token_label(&owned, known);
            let token = InlineToken::new(owned.clone(), owned).with_label(label);
            match content.clone().with_token(range, token) {
                Ok(next) => content = next,
                Err(error) => eprintln!("chip: {error}"),
            }
        }
        // Falha só quando a seleção corta um chip; o texto continua válido sem ele.
        let _ = input.set_tokens(content, cx);
    });
}

/// Mensagem enviada: com chips, cada linha vira palavras e chips que quebram juntos.
/// Clicar em um chip `Imagem N` abre o lightbox quando o anexo correspondente existe no turno.
pub fn prompt_view(
    scope: &str,
    prompt: &str,
    known: &Known,
    attachments: &[ChatAttachment],
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let ranges = chip_ranges(prompt, known);
    if ranges.is_empty() {
        return StyledText::new(prompt.to_owned()).into_any_element();
    }
    let mut offset = 0;
    let lines: Vec<_> = prompt
        .split('\n')
        .map(|line| {
            let start = offset;
            offset += line.len() + 1;
            let mut parts: Vec<AnyElement> = Vec::new();
            let mut at = start;
            for range in ranges
                .iter()
                .filter(|r| r.start >= start && r.end <= start + line.len())
            {
                parts.extend(words(&prompt[at..range.start]));
                let raw = &prompt[range.clone()];
                let mut label = token_label(raw, known);
                if let Some((_, plugin)) = flux_protocol::plugin_mentions(raw).into_iter().next()
                    && !known.plugins.contains(&(plugin.id, plugin.dir))
                {
                    label.push_str(" · indisponível");
                }
                let proj_mention = flux_protocol::project_mentions(raw)
                    .into_iter()
                    .next()
                    .map(|(_, p)| p);
                if let Some(proj) = proj_mention.as_ref()
                    && !known.projects.contains_key(&proj.id)
                {
                    label.push_str(" · indisponível");
                }
                if let Some(proj) = proj_mention.filter(|p| known.projects.contains_key(&p.id)) {
                    let pid = proj.id.clone();
                    let id = SharedString::from(format!(
                        "chip-proj-{scope}-{}-{}",
                        proj.id, range.start
                    ));
                    parts.push(
                        chip(&label, theme)
                            .id(id)
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.85))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.assistant_open = false;
                                this.memory_open = false;
                                this.vault_open = false;
                                this.vault_form.clear_secret(window, cx);
                                this.store.update(cx, |s, cx| s.focus_project(&pid, cx));
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                } else if is_image_label(&label)
                    && let Some(att) = attachments
                        .iter()
                        .find(|a| a.kind == "image" && a.label == label)
                        .cloned()
                {
                    let id =
                        SharedString::from(format!("chip-img-{scope}-{}-{}", att.id, range.start));
                    parts.push(
                        chip(&label, theme)
                            .id(id)
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.85))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.preview_attachment = Some(att.clone());
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                } else {
                    parts.push(chip(&label, theme).into_any_element());
                }
                at = range.end;
            }
            parts.extend(words(&prompt[at..start + line.len()]));
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(4.))
                .gap_y(px(2.))
                .min_h(px(20.))
                .children(parts)
        })
        .collect();
    div().flex().flex_col().children(lines).into_any_element()
}

fn words(text: &str) -> impl Iterator<Item = AnyElement> {
    text.split_whitespace()
        .map(|word| div().min_w_0().child(word.to_owned()).into_any_element())
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::input::{Textarea, TextareaState};
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div,
    };

    use super::{Known, chip_ranges, sync_chips};

    fn known() -> Known {
        Known {
            providers: ["claude".to_owned()].into(),
            commands: ["grill-me".to_owned()].into(),
            plugins: Default::default(),
            projects: Default::default(),
        }
    }

    #[core::prelude::v1::test]
    fn only_known_mentions_become_chips() {
        let text = "@grill-me fale com @claude/haiku, @fulano e a@grill-me";
        let found: Vec<&str> = chip_ranges(text, &known())
            .into_iter()
            .map(|r| &text[r])
            .collect();
        assert_eq!(found, ["@grill-me", "@claude/haiku"]);
    }

    #[core::prelude::v1::test]
    fn recognizes_image_tokens_as_chips() {
        let text = "Olha [Imagem 1] e [Imagem 12], mas não [Imagem 0] nem [Imagem 100]";
        let found: Vec<&str> = chip_ranges(text, &known())
            .into_iter()
            .map(|r| &text[r])
            .collect();
        assert_eq!(found, ["[Imagem 1]", "[Imagem 12]"]);
    }

    #[core::prelude::v1::test]
    fn plugin_references_remain_chips_when_plugin_is_removed() {
        let mention = flux_protocol::PluginMention {
            id: "temas".into(),
            name: "Meus temas".into(),
            dir: "/tmp/temas".into(),
        };
        let token = flux_protocol::encode_plugin_mention(&mention);
        let prompt = format!("Edite {token} e {token}");
        let ranges = chip_ranges(&prompt, &known());
        assert_eq!(ranges.len(), 2);
        assert_eq!(
            super::token_label(&prompt[ranges[0].clone()], &known()),
            "Meus temas"
        );
    }

    struct Harness(Entity<TextareaState>);

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let input = self.0.clone();
            div().size_full().child(
                Textarea::new(&self.0)
                    .token(move |context, _, _| super::editor_chip(context, crate::theme::DARK))
                    .on_token_click(move |event, window, cx| {
                        super::remove_plugin_on_click(event, &input, window, cx)
                    }),
            )
        }
    }

    #[gpui::test]
    fn backspace_removes_the_whole_chip(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let input = cx.new(|cx| TextareaState::new(window, cx));
            input.update(cx, |input, cx| input.focus(window, cx));
            Harness(input)
        });
        let input = view.read_with(cx, |this, _| this.0.clone());
        cx.run_until_parked();
        cx.simulate_input("@grill-me");
        sync_chips(&input, &known(), cx);
        assert!(
            input.read_with(cx, |i, _| i.tokens().is_empty()),
            "sem espaço não é chip"
        );
        cx.simulate_input(" ");
        sync_chips(&input, &known(), cx);
        assert_eq!(input.read_with(cx, |i, _| i.tokens().len()), 1);
        cx.simulate_keystrokes("backspace");
        sync_chips(&input, &known(), cx);
        cx.simulate_keystrokes("backspace");
        assert_eq!(input.read_with(cx, |i, _| i.value().to_string()), "");
    }

    #[gpui::test]
    fn backspace_removes_a_plugin_reference_as_one_chip(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let input = cx.new(|cx| TextareaState::new(window, cx));
            input.update(cx, |input, cx| input.focus(window, cx));
            Harness(input)
        });
        let input = view.read_with(cx, |this, _| this.0.clone());
        cx.run_until_parked();
        let token = flux_protocol::encode_plugin_mention(&flux_protocol::PluginMention {
            id: "temas".into(),
            name: "Temas".into(),
            dir: "/tmp/temas".into(),
        });
        cx.simulate_input(&token);
        sync_chips(&input, &known(), cx);
        assert_eq!(input.read_with(cx, |i, _| i.tokens().len()), 1);
        cx.simulate_keystrokes("backspace");
        assert_eq!(input.read_with(cx, |i, _| i.value().to_string()), "");
    }

    #[gpui::test]
    fn close_button_removes_the_plugin_chip(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let input = cx.new(|cx| TextareaState::new(window, cx));
            input.update(cx, |input, cx| input.focus(window, cx));
            Harness(input)
        });
        let input = view.read_with(cx, |this, _| this.0.clone());
        cx.run_until_parked();
        let token = flux_protocol::encode_plugin_mention(&flux_protocol::PluginMention {
            id: "temas".into(),
            name: "Temas".into(),
            dir: "/tmp/temas".into(),
        });
        cx.simulate_input(&token);
        sync_chips(&input, &known(), cx);
        assert_eq!(input.read_with(cx, |i, _| i.tokens().len()), 1);
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let bounds = input
            .read_with(cx, |i, _| i.range_to_bounds(&(0..token.len())))
            .expect("chip renderizado");
        cx.simulate_click(
            gpui_kit::point(
                bounds.origin.x + bounds.size.width - gpui_kit::px(5.),
                bounds.center().y,
            ),
            gpui_kit::Modifiers::default(),
        );
        assert_eq!(input.read_with(cx, |i, _| i.value().to_string()), "");
    }

    #[gpui::test]
    fn removing_one_plugin_chip_preserves_the_other(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let input = cx.new(|cx| TextareaState::new(window, cx));
            input.update(cx, |input, cx| input.focus(window, cx));
            Harness(input)
        });
        let input = view.read_with(cx, |this, _| this.0.clone());
        cx.run_until_parked();
        let token = flux_protocol::encode_plugin_mention(&flux_protocol::PluginMention {
            id: "temas".into(),
            name: "Temas".into(),
            dir: "/tmp/temas".into(),
        });
        cx.simulate_input(&format!("{token} {token}"));
        sync_chips(&input, &known(), cx);
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        let bounds = input
            .read_with(cx, |i, _| i.range_to_bounds(&(0..token.len())))
            .unwrap();
        cx.simulate_click(
            gpui_kit::point(
                bounds.origin.x + bounds.size.width - gpui_kit::px(5.),
                bounds.center().y,
            ),
            gpui_kit::Modifiers::default(),
        );
        let remaining = input.read_with(cx, |i, _| (i.value().to_string(), i.tokens().len()));
        eprintln!("após remover o primeiro chip: {remaining:?}");
        assert_eq!(remaining.1, 1);
        assert!(remaining.0.contains(&token));
    }

    #[gpui::test]
    fn project_mention_renders_as_removable_chip_even_when_removed(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let input = cx.new(|cx| TextareaState::new(window, cx));
            input.update(cx, |input, cx| input.focus(window, cx));
            Harness(input)
        });
        let input = view.read_with(cx, |this, _| this.0.clone());
        cx.run_until_parked();
        let token = flux_protocol::encode_project_mention(&flux_protocol::ProjectMention {
            id: "proj_old".into(),
            name: "Luna ADE".into(),
        });
        let ranges = chip_ranges(&format!("Analise {token}"), &known());
        assert_eq!(ranges.len(), 1);
        assert_eq!(
            super::token_label(&format!("Analise {token}")[ranges[0].clone()], &known()),
            "#Luna ADE"
        );

        // Quando o projeto existe no catálogo, o chip e `sync_chips` usam o nome confiável do catálogo.
        let mut trusted = known();
        trusted
            .projects
            .insert("proj_old".into(), "Nome Confiável".into());
        let spoofed = flux_protocol::encode_project_mention(&flux_protocol::ProjectMention {
            id: "proj_old".into(),
            name: "NomeForjado".into(),
        });
        assert_eq!(super::token_label(&spoofed, &trusted), "#Nome Confiável");

        cx.simulate_input(&spoofed);
        sync_chips(&input, &trusted, cx);
        assert_eq!(
            input.read_with(cx, |i, _| i.tokens()[0].token().label().to_string()),
            "#Nome Confiável"
        );
        assert_eq!(input.read_with(cx, |i, _| i.tokens().len()), 1);
        cx.simulate_keystrokes("backspace");
        assert_eq!(input.read_with(cx, |i, _| i.value().to_string()), "");
    }
}
