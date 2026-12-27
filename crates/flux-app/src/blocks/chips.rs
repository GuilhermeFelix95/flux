//! Chips de menções `@`: tokens atômicos no composer e elementos na mensagem enviada.

use std::{collections::HashSet, ops::Range};

use flux_protocol::{ChatCommand, Provider};
use gpui_kit::component::input::{InlineToken, InputContent, TextareaState};
use gpui_kit::*;

use crate::{
    blocks::chat::{find_mention_ranges, mention_candidates, provider_icon},
    components::icon,
    theme::Theme,
};

/// Nomes (sem `@`) que viram chip: provedores conhecidos, comandos e skills.
#[derive(Default)]
pub struct Known {
    providers: HashSet<String>,
    commands: HashSet<String>,
}

impl Known {
    pub fn new(providers: &[Provider], agent: &[ChatCommand], skills: &[ChatCommand]) -> Self {
        Self {
            providers: providers.iter().map(|p| p.id.clone()).collect(),
            commands: mention_candidates("", agent, skills)
                .into_iter()
                .map(|c| c.name)
                .collect(),
        }
    }

    fn contains(&self, name: &str) -> bool {
        self.commands.contains(name)
            || name
                .split_once('/')
                .is_some_and(|(provider, _)| self.providers.contains(provider))
    }
}

/// Intervalos `@nome` conhecidos dentro de `text`.
fn chip_ranges(text: &str, known: &Known) -> Vec<Range<usize>> {
    let mut ranges = find_mention_ranges(text);
    ranges.retain(|r| known.contains(&text[r.start + 1..r.end]));
    ranges
}

/// Elemento visual do chip; `name` sem o `@`. Modelos (`provedor/modelo`) são azuis.
pub fn chip(name: &str, theme: Theme) -> Div {
    let (color, icon_name) = match name.split_once('/') {
        Some((provider, _)) => (theme.acc, provider_icon(provider)),
        None => (theme.skill, "cube"),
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

/// Recalcula os chips do campo. Um `@nome` digitado só vira chip depois de um espaço;
/// um chip já existente continua chip mesmo que o espaço seja apagado.
pub fn sync_chips<C: AppContext>(input: &Entity<TextareaState>, known: &Known, cx: &mut C) {
    input.update(cx, |input, cx| {
        let text = input.value().to_string();
        let existing: Vec<Range<usize>> = input.tokens().iter().map(|t| t.range()).collect();
        let mut content = InputContent::new(text.clone());
        for range in chip_ranges(&text, known) {
            let complete = text[range.end..].starts_with(char::is_whitespace);
            if !complete && !existing.contains(&range) {
                continue;
            }
            let token_text = text[range.clone()].to_owned();
            let token = InlineToken::new(token_text.clone(), token_text.clone())
                .with_label(token_text[1..].to_owned());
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
pub fn prompt_view(prompt: &str, known: &Known, theme: Theme) -> AnyElement {
    let ranges = chip_ranges(prompt, known);
    if ranges.is_empty() {
        return StyledText::new(prompt.to_owned()).into_any_element();
    }
    let mut offset = 0;
    let lines = prompt.split('\n').map(|line| {
        let start = offset;
        offset += line.len() + 1;
        let mut parts: Vec<AnyElement> = Vec::new();
        let mut at = start;
        for range in ranges
            .iter()
            .filter(|r| r.start >= start && r.end <= start + line.len())
        {
            parts.extend(words(&prompt[at..range.start]));
            parts.push(chip(&prompt[range.start + 1..range.end], theme).into_any_element());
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
    });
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

    struct Harness(Entity<TextareaState>);

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(Textarea::new(&self.0))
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
        assert!(input.read_with(cx, |i, _| i.tokens().is_empty()), "sem espaço não é chip");
        cx.simulate_input(" ");
        sync_chips(&input, &known(), cx);
        assert_eq!(input.read_with(cx, |i, _| i.tokens().len()), 1);
        cx.simulate_keystrokes("backspace");
        sync_chips(&input, &known(), cx);
        cx.simulate_keystrokes("backspace");
        assert_eq!(input.read_with(cx, |i, _| i.value().to_string()), "");
    }
}
