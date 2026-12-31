//! Os bichinhos em cena.

use super::bots_page::bot_status;
use super::*;
use crate::blocks::pet::{self, Animal, PetMood, PetView};
use crate::theme::radius;
use flux_protocol::tr;

fn pet_mood(store: &Store, theme: Theme, thread: &str) -> PetMood {
    let state = bot_status(store, theme, Some(thread)).1;
    if state == tr!("Aguardando você", "Waiting for you") {
        PetMood::Attention
    } else if state == tr!("Trabalhando", "Working") {
        PetMood::Working
    } else if state == tr!("Falhou", "Failed") {
        PetMood::Error
    } else {
        PetMood::Idle
    }
}

impl Shell {
    pub(super) fn animal_of(&self, thread: &str) -> Animal {
        Animal::resolve(self.prefs.bot_pets.get(thread), thread)
    }

    /// Bicho animado num lugar da tela; `slot` é único por lugar.
    pub(super) fn pet_at(
        &self,
        slot: String,
        animal: Animal,
        mood: PetMood,
        size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = self
            .pets
            .borrow_mut()
            .entry(slot.clone())
            .or_insert_with(|| cx.new(|_| PetView::new(&slot, size)))
            .clone();
        view.update(cx, |view, cx| view.sync(animal, mood, cx));
        view.cached(StyleRefinement::default().flex_none().size(px(size)))
            .into_any_element()
    }

    /// O bicho do bot, animado, conforme o que ele está fazendo.
    pub(super) fn bot_pet(
        &self,
        place: &str,
        thread: &str,
        size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mood = pet_mood(self.store.read(cx), self.theme, thread);
        let animal = self.animal_of(thread);
        self.pet_at(format!("{place}:{thread}"), animal, mood, size, cx)
    }

    /// Faixa no topo da conversa do bot: o bicho sempre à vista; clicar troca.
    pub(super) fn pet_stage(&self, thread: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let id = thread.to_owned();
        let pet = self.bot_pet("stage", thread, 76., cx);
        div()
            .flex()
            .flex_none()
            .justify_center()
            .pt_2()
            .child(
                div()
                    .id("bot-pet")
                    .debug_selector(|| "bot-pet".into())
                    .cursor_pointer()
                    .rounded(px(radius::LG))
                    .p_1()
                    .hover(|d| d.bg(rgb(theme.hover)))
                    .tooltip(|window, cx| {
                        Tooltip::new(tr!("Editar bot", "Edit bot")).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_edit_bot(id.clone(), window, cx)
                    }))
                    .child(pet),
            )
            .into_any_element()
    }

    /// Miniatura parada, para listas.
    pub(super) fn pet_still(&self, thread: &str, size: f32) -> AnyElement {
        pet::still(self.animal_of(thread), size).into_any_element()
    }
}
