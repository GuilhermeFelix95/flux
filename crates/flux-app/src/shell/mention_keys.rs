//! Teclas do popover `@` enquanto o foco está no campo de mensagem.

use gpui_kit::component::input::{Escape, IndentInline, MoveDown, MoveUp};
use gpui_kit::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MentionKey {
    Down,
    Up,
    Accept,
    Dismiss,
}

/// Retorna `true` quando o popover consumiu a tecla.
type Handler<V> = fn(&mut V, MentionKey, &mut Window, &mut Context<V>) -> bool;

/// `↑`, `↓`, `Tab` e `Esc` são ações do campo de texto: o GPUI as despacha antes de
/// qualquer `KeyDownEvent`, por isso a captura precisa ser de ação.
pub(crate) fn capture_mention_keys<V: 'static>(
    el: Div,
    cx: &mut Context<V>,
    on: Handler<V>,
) -> Div {
    fn capture<V: 'static, A: Action>(
        el: Div,
        cx: &mut Context<V>,
        key: MentionKey,
        on: Handler<V>,
    ) -> Div {
        el.capture_action(cx.listener(move |this, _: &A, window, cx| {
            if on(this, key, window, cx) {
                cx.stop_propagation();
            }
        }))
    }
    let el = capture::<V, MoveDown>(el, cx, MentionKey::Down, on);
    let el = capture::<V, MoveUp>(el, cx, MentionKey::Up, on);
    let el = capture::<V, IndentInline>(el, cx, MentionKey::Accept, on);
    capture::<V, Escape>(el, cx, MentionKey::Dismiss, on)
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::input::{Textarea, TextareaState};
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div,
    };

    use super::{MentionKey, capture_mention_keys};

    struct Harness {
        input: Entity<TextareaState>,
        seen: Vec<MentionKey>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            capture_mention_keys(div().size_full(), cx, |this: &mut Self, key, _, _| {
                this.seen.push(key);
                true
            })
            .child(Textarea::new(&self.input))
        }
    }

    #[gpui::test]
    fn arrows_reach_the_popover_while_the_composer_is_focused(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let input = cx.new(|cx| TextareaState::new(window, cx).submit_on_enter(true));
            input.update(cx, |input, cx| input.focus(window, cx));
            Harness {
                input,
                seen: Vec::new(),
            }
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("down up tab escape");
        let seen = view.read_with(cx, |this, _| this.seen.clone());
        eprintln!("teclas recebidas pelo popover: {seen:?}");
        use MentionKey::{Accept, Dismiss, Down, Up};
        assert_eq!(seen, [Down, Up, Accept, Dismiss]);
    }
}
