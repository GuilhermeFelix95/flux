//! Criar e editar um bot: identidade, memória própria e modelos prontos.

use super::*;
use crate::blocks::pet::{Animal, PetMood};
use crate::components::{self, ButtonKind, icon};
use crate::theme::radius;
use flux_protocol::tr;
use gpui_kit::component::input::Textarea;

/// Formulário aberto: `edit` é o bot sendo editado; sem ele, cria um bot.
pub(super) struct BotForm {
    edit: Option<String>,
    animal: Animal,
    project: Option<String>,
    /// Na edição, os campos só valem depois que o perfil chega do daemon.
    loaded: bool,
}

/// Modelo pronto: nome, função e instruções.
fn templates() -> [(&'static str, &'static str, &'static str); 3] {
    [
        (
            tr!("Revisor de PR", "PR reviewer"),
            tr!(
                "Revisa pull requests antes do merge",
                "Reviews pull requests before merge"
            ),
            tr!(
                "Revise o PR ou a branch que eu indicar. Procure bugs, regressões e testes faltando. Entregue os achados do mais grave ao menos grave, com arquivo e linha. Não altere código, não aprove e não faça merge sem eu pedir.",
                "Review the PR or branch I point to. Look for bugs, regressions and missing tests. Report findings from most to least severe, with file and line. Do not change code, approve or merge unless I ask."
            ),
        ),
        (
            tr!("Triagem", "Triage"),
            tr!("Organiza issues novas", "Sorts new issues"),
            tr!(
                "Leia as issues que eu indicar. Para cada uma, resuma o problema, aponte duplicatas, sugira prioridade e diga o que falta para reproduzir. Não feche, não comente e não rotule sem eu aprovar.",
                "Read the issues I point to. For each one, summarize the problem, point out duplicates, suggest a priority and say what is missing to reproduce it. Do not close, comment or label without my approval."
            ),
        ),
        (
            tr!("Resumo do dia", "Daily digest"),
            tr!("Resume o que mudou no projeto", "Sums up what changed"),
            tr!(
                "Resuma o que mudou no projeto desde a última vez: commits, PRs e o que precisa da minha atenção. Separe fatos verificados de opinião e diga o que não conseguiu checar. Somente leitura.",
                "Sum up what changed in the project since last time: commits, PRs and what needs my attention. Separate verified facts from opinion and say what you could not check. Read only."
            ),
        ),
    ]
}

impl Shell {
    fn set_bot_fields(&mut self, values: [&str; 4], window: &mut Window, cx: &mut Context<Self>) {
        let [name, role, instructions, memory] = values.map(str::to_owned);
        self.bot_name
            .update(cx, |i, cx| i.set_value(name, window, cx));
        self.bot_role
            .update(cx, |i, cx| i.set_value(role, window, cx));
        self.bot_instructions
            .update(cx, |i, cx| i.set_value(instructions, window, cx));
        self.bot_memory
            .update(cx, |i, cx| i.set_value(memory, window, cx));
    }

    pub(super) fn open_new_bot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_bot_page(cx);
        let count = self.store.read(cx).bot_threads.len();
        self.bot_form = Some(BotForm {
            edit: None,
            animal: Animal::ALL[count % Animal::ALL.len()],
            project: None,
            loaded: true,
        });
        self.set_bot_fields([""; 4], window, cx);
        self.bot_name
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(super) fn open_edit_bot(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bot_form = Some(BotForm {
            edit: Some(id.clone()),
            animal: self.animal_of(&id),
            project: None,
            loaded: false,
        });
        self.set_bot_fields([""; 4], window, cx);
        self.store.update(cx, |s, _| {
            s.load_bot_profile(&id);
            s.ensure_chat_loaded(&id);
        });
        cx.notify();
    }

    /// Preenche o formulário com o perfil que chegou e o fecha depois de salvar.
    pub(super) fn sync_bot_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.bot_form else {
            return;
        };
        let Some(id) = form.edit.clone() else {
            return;
        };
        if self.store.read(cx).bot_saved {
            self.store.update(cx, |s, _| s.bot_saved = false);
            self.bot_form = None;
            cx.notify();
            return;
        }
        if form.loaded {
            return;
        }
        let store = self.store.read(cx);
        let Some(profile) = store.bot_profile.clone().filter(|p| p.thread_id == id) else {
            return;
        };
        let name = store
            .bot_threads
            .iter()
            .find(|bot| bot.id == id)
            .map(|bot| bot.title.clone())
            .unwrap_or_default();
        let project = store
            .bot_threads
            .iter()
            .find(|b| b.id == id)
            .and_then(|b| store.workspaces.iter().find(|w| w.id == b.workspace_id))
            .map(|w| w.project_id.clone());
        self.set_bot_fields(
            [&name, &profile.role, &profile.instructions, &profile.memory],
            window,
            cx,
        );
        if let Some(form) = &mut self.bot_form {
            form.loaded = true;
            form.project = project;
        }
        cx.notify();
    }

    fn submit_bot_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.bot_form else {
            return;
        };
        let name = self.bot_name.read(cx).value().trim().to_owned();
        if name.is_empty() || !form.loaded {
            return;
        }
        let role = self.bot_role.read(cx).value().trim().to_owned();
        let instructions = self.bot_instructions.read(cx).value().trim().to_owned();
        let animal = form.animal.id().to_owned();
        if let Some(id) = form.edit.clone() {
            let memory = self.bot_memory.read(cx).value().trim().to_owned();
            self.prefs.bot_pets.insert(id.clone(), animal);
            self.prefs.save();
            // Fica aberto até o daemon confirmar: um texto recusado não se perde.
            let project = form.project.clone();
            self.store.update(cx, |s, _| {
                s.update_bot(
                    &id,
                    &name,
                    &role,
                    &instructions,
                    &memory,
                    project.as_deref(),
                )
            });
        } else {
            if self.store.read(cx).assistant_thread_id.is_none() {
                return;
            }
            let project = form.project.clone();
            self.store.update(cx, |s, _| {
                s.create_bot(&name, &role, &instructions, project.as_deref(), animal)
            });
            self.bot_form = None;
        }
        cx.notify();
    }

    /// O bot criado pela tela chega do daemon: grava o bicho e abre a conversa.
    pub(super) fn adopt_new_bot(&mut self, cx: &mut Context<Self>) {
        if self.store.read(cx).created_bot.is_none() {
            return;
        }
        if let Some((id, animal, interview)) = self.store.update(cx, |s, _| s.created_bot.take()) {
            self.prefs.bot_pets.insert(id.clone(), animal);
            self.prefs.save();
            self.open_bot_chat(Some(id.clone()), cx);
            if interview {
                self.store.update(cx, |s, _| {
                    s.prompt(
                        &id,
                        tr!(
                            "Vamos configurar você: faça as perguntas que precisar.",
                            "Let's set you up: ask whatever you need."
                        ),
                        &[],
                    )
                });
            }
        }
    }

    pub(super) fn ask_remove_bot(&mut self, id: String, cx: &mut Context<Self>) {
        self.confirm_anim += 1;
        self.confirm = Some(ConfirmModal {
            title: tr!("Remover este bot?", "Remove this bot?"),
            detail: tr!(
                "O bot, as instruções, a memória e todas as conversas dele serão apagados. Os arquivos dos projetos não mudam.",
                "The bot, its instructions, memory and all of its chats will be deleted. Project files are unchanged."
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
        let store = self.store.read(cx);
        let ready = store.assistant_thread_id.is_some();
        let projects: Vec<(Option<String>, String)> =
            std::iter::once((None, tr!("Nenhum", "None").to_owned()))
                .chain(
                    store
                        .projects
                        .iter()
                        .map(|p| (Some(p.id.clone()), p.name.clone())),
                )
                .collect();
        let label = |text: &'static str| {
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .child(text)
        };
        let boxed = || {
            div()
                .px_2()
                .py_1()
                .rounded(px(radius::MD))
                .border_1()
                .border_color(rgb(theme.line))
        };
        let field = |title: &'static str, input: AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(label(title))
                .child(boxed().child(input))
        };
        let chip = |id: String, text: String, on: bool| {
            div()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id)
                .px_2()
                .py_1()
                .rounded(px(radius::MD))
                .border_1()
                .border_color(rgb(if on { theme.focus } else { theme.line }))
                .text_size(px(12.))
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(theme.raise)))
                .hover(|d| d.bg(rgb(theme.hover)))
                .child(text)
        };

        let pets: Vec<AnyElement> = Animal::ALL
            .into_iter()
            .map(|animal| {
                let on = animal == chosen;
                let mood = if on { PetMood::Happy } else { PetMood::Idle };
                let view = self.pet_at(format!("pick:{}", animal.id()), animal, mood, 40., cx);
                let selector = format!("pet-{}", animal.id());
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .p_1()
                    .rounded(px(radius::LG))
                    .border_1()
                    .border_color(rgb(if on { theme.focus } else { theme.pane }))
                    .cursor_pointer()
                    .when(on, |d| d.bg(rgb(theme.raise)))
                    .hover(|d| d.bg(rgb(theme.hover)))
                    .tooltip(move |window, cx| Tooltip::new(animal.label()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = &mut this.bot_form {
                            form.animal = animal;
                        }
                        cx.notify();
                    }))
                    .child(view)
                    .into_any_element()
            })
            .collect();

        let starters = creating.then(|| {
            div().flex().flex_wrap().items_center().gap_1().children(
                std::iter::once(label(tr!("Começar de", "Start from")).into_any_element()).chain(
                    templates().into_iter().enumerate().map(|(i, template)| {
                        let (name, role, instructions) = template;
                        chip(format!("bot-template-{i}"), name.to_owned(), false)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_bot_fields([name, role, instructions, ""], window, cx);
                            }))
                            .into_any_element()
                    }),
                ),
            )
        });
        let project_row = Some({
            let picked = form.project.clone();
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(label(tr!("Projeto", "Project")))
                .child(div().flex().flex_wrap().gap_1().children(
                    projects.into_iter().enumerate().map(|(i, (id, name))| {
                        chip(format!("bot-project-{i}"), name, id == picked).on_click(cx.listener(
                            move |this, _, _, cx| {
                                if let Some(form) = &mut this.bot_form {
                                    form.project = id.clone();
                                }
                                cx.notify();
                            },
                        ))
                    }),
                ))
        });
        let store = self.store.read(cx);
        // Os seletores usam as mesmas operações da caixa de mensagem.
        let settings = form.edit.as_ref().and_then(|id| {
            let thread = store.bot_threads.iter().find(|t| &t.id == id)?;
            let permissions = [
                ("ask", tr!("Perguntar", "Ask")),
                ("auto_edit", tr!("Auto-editar", "Auto-edit")),
                ("autonomous", tr!("Autônomo", "Autonomous")),
            ]
            .into_iter()
            .map(|(mode, name)| {
                let id = id.clone();
                chip(format!("bot-mode-{mode}"), name.into(), thread.mode == mode).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.set_mode(&id, mode, cx);
                            if let Some(bot) = s.bot_threads.iter_mut().find(|b| b.id == id) {
                                bot.mode = mode.into();
                            }
                        });
                        cx.notify();
                    }),
                )
            });
            let options = store
                .chats
                .get(id)
                .map(|c| &c.config_options)
                .filter(|o| !o.is_empty())
                .or_else(|| store.model_cache.get(&thread.provider_id));
            let model = options.and_then(|opts| {
                opts.iter()
                    .find(|o| o.category == "model" || o.id == "model")
            });
            let models = model.map(|model| {
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(model.options.iter().enumerate().map(|(index, choice)| {
                        let (id, config, value) =
                            (id.clone(), model.id.clone(), choice.value.clone());
                        chip(
                            format!("bot-model-{index}"),
                            choice.name.clone(),
                            choice.value == model.current,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.store
                                .update(cx, |s, cx| s.set_config(&id, &config, &value, cx));
                            cx.notify();
                        }))
                    }))
            });
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(label(tr!(
                        "Permissão (aplicada ao selecionar)",
                        "Permission (applied on selection)"
                    )))
                    .child(div().flex().flex_wrap().gap_1().children(permissions))
                    .child(label(tr!(
                        "Modelo (aplicado ao selecionar)",
                        "Model (applied on selection)"
                    )))
                    .children(models)
                    .when(model.is_none(), |d| {
                        d.child(label(tr!(
                            "Abra a conversa para carregar os modelos.",
                            "Open the chat to load models."
                        )))
                    }),
            )
        });
        let close = |this: &mut Shell, cx: &mut Context<Shell>| {
            this.bot_form = None;
            cx.notify();
        };
        let fields = div()
            .id("bot-form-fields")
            .flex()
            .flex_col()
            .gap(px(10.))
            .max_h(px(440.))
            .overflow_y_scroll()
            .children(starters)
            .child(field(
                tr!("Nome", "Name"),
                Input::new(&self.bot_name)
                    .appearance(false)
                    .into_any_element(),
            ))
            .child(field(
                tr!("Função", "Role"),
                Input::new(&self.bot_role)
                    .appearance(false)
                    .into_any_element(),
            ))
            .child(field(
                tr!("Instruções", "Instructions"),
                Textarea::new(&self.bot_instructions)
                    .appearance(false)
                    .into_any_element(),
            ))
            .when(!creating, |c| {
                c.child(field(
                    tr!("Memória", "Memory"),
                    Textarea::new(&self.bot_memory)
                        .appearance(false)
                        .into_any_element(),
                ))
            })
            .children(settings)
            .children(project_row)
            .when(!creating, |d| {
                d.child(label(tr!(
                    "Trocar o projeto inicia uma nova sessão; o histórico fica salvo.",
                    "Changing project starts a new session; history stays saved."
                )))
            })
            .child(div().flex().flex_wrap().gap_1().children(pets));

        let card = dialog("bot-form", theme, 520.)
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
                                tr!("Editar bot", "Edit bot")
                            }),
                    ),
            )
            .child(fields)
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
            .when(creating, |c| {
                c.child(label(tr!(
                    "Sem instruções, o bot entrevista você na primeira conversa.",
                    "Without instructions, the bot interviews you in its first chat."
                )))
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
                        .when(!form.loaded, |b| b.opacity(0.4))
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
}
