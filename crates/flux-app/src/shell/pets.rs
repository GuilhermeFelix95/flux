//! Os bichinhos em cena, a criação de bots e a escolha do personagem.

use super::bots_page::bot_status;
use super::*;
use crate::blocks::pet::{self, Animal, PetMood, PetView};
use crate::components::{self, ButtonKind, icon};
use crate::theme::radius;
use flux_protocol::tr;

/// Formulário aberto: `edit` troca o personagem de um bot; sem ele, cria um bot.
pub(super) struct BotForm {
    edit: Option<String>,
    animal: Animal,
}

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
    fn pet_at(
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
                        Tooltip::new(tr!("Trocar personagem", "Change character")).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.bot_form = Some(BotForm {
                            edit: Some(id.clone()),
                            animal: this.animal_of(&id),
                        });
                        cx.notify();
                    }))
                    .child(pet),
            )
            .into_any_element()
    }

    pub(super) fn open_new_bot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_bot_page(cx);
        let count = self.store.read(cx).bot_threads.len();
        self.bot_form = Some(BotForm {
            edit: None,
            animal: Animal::ALL[count % Animal::ALL.len()],
        });
        self.bot_name.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        self.bot_instructions
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn submit_bot_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.bot_form else {
            return;
        };
        let animal = form.animal.id().to_owned();
        if let Some(id) = form.edit.clone() {
            self.prefs.bot_pets.insert(id, animal);
            self.prefs.save();
        } else {
            let name = self.bot_name.read(cx).value().trim().to_owned();
            let instructions = self.bot_instructions.read(cx).value().trim().to_owned();
            let ready = self.store.read(cx).assistant_thread_id.is_some();
            if name.is_empty() || instructions.is_empty() || !ready {
                return;
            }
            self.store
                .update(cx, |s, _| s.create_bot(&name, &instructions, animal));
        }
        self.bot_form = None;
        cx.notify();
    }

    /// O bot criado pela tela chega do daemon: grava o bicho e abre a conversa.
    pub(super) fn adopt_new_bot(&mut self, cx: &mut Context<Self>) {
        if self.store.read(cx).created_bot.is_none() {
            return;
        }
        if let Some((id, animal)) = self.store.update(cx, |s, _| s.created_bot.take()) {
            self.prefs.bot_pets.insert(id.clone(), animal);
            self.prefs.save();
            self.open_bot_chat(Some(id), cx);
        }
    }

    pub(super) fn ask_remove_bot(&mut self, id: String, cx: &mut Context<Self>) {
        self.confirm_anim += 1;
        self.confirm = Some(ConfirmModal {
            title: tr!("Remover este bot?", "Remove this bot?"),
            detail: tr!(
                "O bot, as instruções e todas as conversas dele serão apagados. Os arquivos dos projetos não mudam.",
                "The bot, its instructions and all of its chats will be deleted. Project files are unchanged."
            ),
            confirm_label: tr!("Remover bot", "Remove bot"),
            destructive: true,
            action: ConfirmAction::DeleteThread(id),
        });
        cx.notify();
    }

    /// O que sobra de um bot apagado: a tela aberta e o bicho escolhido.
    pub(super) fn forget_bot(&mut self, id: &str) {
        if self.bot_page.as_deref() == Some(id) {
            self.bot_page = None;
            self.bot_chat_open = false;
        }
        if self.prefs.bot_pets.remove(id).is_some() {
            self.prefs.save();
        }
    }

    pub(super) fn bot_form_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let form = self.bot_form.as_ref()?;
        let theme = self.theme;
        let creating = form.edit.is_none();
        let chosen = form.animal;
        let ready = self.store.read(cx).assistant_thread_id.is_some();
        let pets: Vec<AnyElement> = Animal::ALL
            .into_iter()
            .map(|animal| {
                let on = animal == chosen;
                let mood = if on { PetMood::Happy } else { PetMood::Idle };
                let view = self.pet_at(format!("pick:{}", animal.id()), animal, mood, 56., cx);
                let selector = format!("pet-{}", animal.id());
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .w(px(76.))
                    .py_1()
                    .rounded(px(radius::LG))
                    .border_1()
                    .border_color(rgb(if on { theme.focus } else { theme.pane }))
                    .cursor_pointer()
                    .when(on, |d| d.bg(rgb(theme.raise)))
                    .hover(|d| d.bg(rgb(theme.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = &mut this.bot_form {
                            form.animal = animal;
                        }
                        cx.notify();
                    }))
                    .child(view)
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(theme.mut_))
                            .child(animal.label()),
                    )
                    .into_any_element()
            })
            .collect();
        let field = |input: &Entity<InputState>| {
            div()
                .px_2()
                .py_1()
                .rounded(px(radius::MD))
                .border_1()
                .border_color(rgb(theme.line))
                .child(Input::new(input).appearance(false))
        };
        let close = |this: &mut Shell, cx: &mut Context<Shell>| {
            this.bot_form = None;
            cx.notify();
        };
        let card = dialog("bot-form", theme, 440.)
            .gap(px(12.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("agent", 15., theme.mut_))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if creating {
                                tr!("Novo bot", "New bot")
                            } else {
                                tr!("Trocar personagem", "Change character")
                            }),
                    ),
            )
            .when(creating, |c| {
                c.child(field(&self.bot_name))
                    .child(field(&self.bot_instructions))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(4.))
                    .children(pets),
            )
            .when(creating && !ready, |c| {
                c.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(12.))
                        .text_color(rgb(theme.warn))
                        .child(tr!(
                            "Inicie o Flux Bot para criar bots.",
                            "Start Flux Bot to create bots."
                        ))
                        .child(
                            components::button(
                                "bot-form-start",
                                theme,
                                ButtonKind::Secondary,
                                tr!("Iniciar", "Start"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| s.start_assistant_thread(cx));
                            })),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        components::button(
                            "bot-form-cancel",
                            theme,
                            ButtonKind::Secondary,
                            tr!("Cancelar", "Cancel"),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| close(this, cx))),
                    )
                    .child(
                        components::button(
                            "bot-form-ok",
                            theme,
                            ButtonKind::Primary,
                            if creating {
                                tr!("Criar bot", "Create bot")
                            } else {
                                tr!("Salvar", "Save")
                            },
                        )
                        .debug_selector(|| "bot-form-ok".into())
                        .on_click(cx.listener(|this, _, _, cx| this.submit_bot_form(cx))),
                    ),
            );
        Some(
            backdrop("bot-form-backdrop")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| close(this, cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }

    /// Miniatura parada, para listas.
    pub(super) fn pet_still(&self, thread: &str, size: f32) -> AnyElement {
        pet::still(self.animal_of(thread), size).into_any_element()
    }
}
