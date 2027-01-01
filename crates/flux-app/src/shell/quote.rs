//! Citar na mensagem o trecho selecionado da conversa.

use gpui_kit::base::TextSelection;
use gpui_kit::*;

use super::Shell;

/// O rascunho com o trecho acrescentado como citação, pronto para o comentário embaixo.
pub(crate) fn with_quote(draft: &str, selected: &str) -> String {
    let quote: Vec<String> = selected
        .trim()
        .lines()
        .map(|line| format!("> {line}").trim_end().to_owned())
        .collect();
    let before = draft.trim_end();
    let gap = if before.is_empty() { "" } else { "\n\n" };
    format!("{before}{gap}{}\n\n", quote.join("\n"))
}

impl Shell {
    /// Depois de soltar o mouse na conversa: guarda o que ficou selecionado.
    pub(crate) fn note_selection(
        &mut self,
        thread: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shell = cx.entity();
        // A seleção só fecha depois deste evento.
        window.defer(cx, move |window, cx| {
            let selected = TextSelection::selected_text(window, cx);
            shell.update(cx, |this, cx| {
                let quote = Some(selected).filter(|text| !text.trim().is_empty());
                if let Some(composer) = this.composers.get_mut(&thread)
                    && composer.quote != quote
                {
                    composer.quote = quote;
                    cx.notify();
                }
            });
        });
    }

    /// Botão "Citar": leva o trecho para o campo de mensagem.
    pub(crate) fn quote_selection(
        &mut self,
        thread: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(composer) = self.composers.get_mut(thread) else {
            return;
        };
        let Some(selected) = composer.quote.take() else {
            return;
        };
        composer.input.update(cx, |input, cx| {
            let text = with_quote(&input.value(), &selected);
            input.set_value(text, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::with_quote;

    #[core::prelude::v1::test]
    fn the_selection_becomes_a_quote_after_the_draft() {
        assert_eq!(with_quote("", "uma\n\nduas\n"), "> uma\n>\n> duas\n\n");
        assert_eq!(with_quote("veja isto  \n", "x"), "veja isto\n\n> x\n\n");
    }
}
