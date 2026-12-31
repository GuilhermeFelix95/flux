//! Trabalho recorrente de um bot: habilidades, rotinas e entregas.
use super::*;
use crate::components::{self, ButtonKind};
use crate::theme::radius;
use flux_protocol::tr;
use gpui_kit::component::input::Textarea;
use serde_json::json;

pub(super) struct BotWorkPanel {
    thread: String,
    pub(super) name: Entity<InputState>,
    pub(super) instructions: Entity<TextareaState>,
    pub(super) time: Entity<InputState>,
    pub(super) delegation_task: Entity<TextareaState>,
    routine: bool,
    delegation_form: bool,
    code_form: bool,
    error: Option<String>,
    saving: Option<u64>,
    saving_delegation: Option<String>,
    edit: Option<String>,
}
fn status(value: &str) -> &'static str {
    match value {
        "proposed" => tr!("Aguardando sua aprovação", "Awaiting your approval"),
        "completed" => tr!("Concluída", "Completed"),
        "scheduled" => tr!("Agendada", "Scheduled"),
        "running" => tr!("Em andamento", "Running"),
        "waiting_approval" => tr!("Aguardando você", "Waiting for you"),
        "missed" => tr!("Horário perdido", "Missed schedule"),
        "interrupted" => tr!("Interrompida", "Interrupted"),
        "cancelled" => tr!("Cancelada", "Cancelled"),
        _ => tr!("Falhou", "Failed"),
    }
}
fn minute(text: &str) -> Option<u32> {
    let (hour, minute) = text.trim().split_once(':')?;
    let (hour, minute) = (hour.parse::<u32>().ok()?, minute.parse::<u32>().ok()?);
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}
impl Shell {
    pub(super) fn open_bot_work(
        &mut self,
        thread: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = cx
            .new(|cx| InputState::new(window, cx).placeholder(tr!("Nome da tarefa", "Task name")));
        let instructions = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(tr!(
                "O que fazer, fontes, entrega e aprovações",
                "Task, sources, deliverable and approvals"
            ))
        });
        let time = cx.new(|cx| InputState::new(window, cx).default_value("09:00"));
        let delegation_task = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(tr!(
                "Tarefa completa para o outro bot, entrega e aprovações",
                "Complete task for the other bot, deliverable and approvals"
            ))
        });
        self.store.update(cx, |s, _| s.load_bot_work(&thread));
        self.bot_work_panel = Some(BotWorkPanel {
            thread,
            name,
            instructions,
            time,
            delegation_task,
            routine: true,
            delegation_form: false,
            code_form: false,
            error: None,
            saving: None,
            saving_delegation: None,
            edit: None,
        });
        cx.notify();
    }
    fn fill_bot_work_draft(
        &mut self,
        name: String,
        instructions: String,
        minute: Option<u32>,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = &mut self.bot_work_panel else {
            return;
        };
        if panel.saving.is_some() {
            return;
        }
        panel
            .name
            .update(cx, |input, cx| input.set_value(name, window, cx));
        panel
            .instructions
            .update(cx, |input, cx| input.set_value(instructions, window, cx));
        if let Some(minute) = minute {
            panel.time.update(cx, |input, cx| {
                input.set_value(format!("{:02}:{:02}", minute / 60, minute % 60), window, cx)
            });
        }
        panel.routine = minute.is_some();
        panel.delegation_form = false;
        panel.code_form = false;
        panel.edit = id;
        panel.error = None;
        cx.notify();
    }
    fn save_bot_work_form(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.bot_work_panel else {
            return;
        };
        if panel.saving.is_some() {
            return;
        }
        let name = panel.name.read(cx).value().trim().to_owned();
        let instructions = panel.instructions.read(cx).value().trim().to_owned();
        let time = minute(&panel.time.read(cx).value());
        if name.is_empty() || instructions.is_empty() || (panel.routine && time.is_none()) {
            panel.error = Some(
                tr!(
                    "Preencha nome e tarefa. Use um horário como 09:00.",
                    "Fill in name and task. Use a time such as 09:00."
                )
                .into(),
            );
            cx.notify();
            return;
        }
        panel.error = None;
        panel.saving_delegation = None;
        let params = if panel.routine {
            json!({"action":"routine_save","name":name,"prompt":instructions,"minute_of_day":time,"id":panel.edit})
        } else {
            json!({"action":"skill_save","name":name,"instructions":instructions,"id":panel.edit})
        };
        panel.saving = self
            .store
            .update(cx, |s, _| s.submit_bot_work_form(&panel.thread, params));
        cx.notify();
    }
    fn submit_bot_task(&mut self, target: Option<&str>, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.bot_work_panel else {
            return;
        };
        if panel.saving.is_some() {
            return;
        }
        let task = panel.delegation_task.read(cx).value().trim().to_owned();
        if task.is_empty() {
            panel.error = Some(tr!("Descreva a tarefa.", "Describe the task.").into());
            cx.notify();
            return;
        }
        panel.error = None;
        panel.saving = self.store.update(cx, |s, _| {
            let params = if let Some(target) = target {
                json!({"action":"delegate","target_thread_id":target,"task":task})
            } else {
                json!({"action":"code_run","task":task})
            };
            s.submit_bot_work_form(&panel.thread, params)
        });
        panel.saving_delegation = panel.saving.map(|_| task);
        cx.notify();
    }
    pub(super) fn sync_bot_work_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.bot_work_panel else {
            return;
        };
        let store = self.store.read(cx);
        let Some((id, result)) = &store.bot_work_form_result else {
            return;
        };
        if panel.saving != Some(*id) {
            return;
        }
        panel.saving = None;
        let delegation = panel.saving_delegation.take();
        if let Err(error) = result {
            panel.error = Some(error.clone());
            return;
        }
        if let Some(task) = delegation {
            if panel.delegation_task.read(cx).value().trim() == task {
                panel
                    .delegation_task
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
            return;
        }
        panel.edit = None;
        panel
            .name
            .update(cx, |input, cx| input.set_value("", window, cx));
        panel
            .instructions
            .update(cx, |input, cx| input.set_value("", window, cx));
    }
    pub(super) fn bot_work_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.bot_work_panel.as_ref().is_some_and(|panel| {
            panel.name.read(cx).focus_handle(cx).is_focused(window)
                || panel
                    .instructions
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                || panel.time.read(cx).focus_handle(cx).is_focused(window)
                || panel
                    .delegation_task
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
        })
    }
    pub(super) fn bot_work_summary(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let work = store.bot_work.as_ref().filter(|w| w.thread_id == id);
        let waiting = store.attention.iter().any(|a| a.thread_id == id)
            || store.pending_questions.contains_key(id);
        let has_proposals =
            work.is_some_and(|w| w.delegations.iter().any(|d| d.status == "proposed"));
        let summary = work
            .map(|w| {
                format!(
                    "{} skills · {} {} · {} {}",
                    w.skills.iter().filter(|s| s.enabled).count(),
                    w.routines.iter().filter(|r| r.enabled).count(),
                    tr!("rotinas ativas", "active routines"),
                    w.runs.len(),
                    tr!("execuções recentes", "recent runs")
                )
            })
            .unwrap_or_else(|| {
                tr!(
                    "Skills, rotinas e entregas",
                    "Skills, routines and deliverables"
                )
                .into()
            });
        let last = work
            .and_then(|w| w.runs.first())
            .map(|r| format!("{} · {}", r.name, status(&r.status)));
        let id = id.to_owned();
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(theme.line))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.mut_))
                    .child(summary)
                    .children(last.map(|text| div().truncate().child(text))),
            )
            .when(has_proposals, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(theme.warn))
                        .child(tr!("Repasse para revisar", "Handoff to review")),
                )
            })
            .when(waiting, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(theme.warn))
                        .child(tr!(
                            "Aguardando você na conversa",
                            "Waiting for you in chat"
                        )),
                )
            })
            .child(
                components::button(
                    "bot-work-open",
                    theme,
                    ButtonKind::Secondary,
                    tr!("Trabalho do bot", "Bot work"),
                )
                .debug_selector(|| "bot-work-open".into())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_bot_work(id.clone(), window, cx)
                })),
            )
            .into_any_element()
    }
    pub(super) fn bot_work_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = self.bot_work_panel.as_ref()?;
        let theme = self.theme;
        let store = self.store.read(cx);
        let work = store
            .bot_work
            .as_ref()
            .filter(|w| w.thread_id == panel.thread);
        let heading = |text: &'static str| {
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text)
        };
        let muted = |text: String| {
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.mut_))
                .child(text)
        };
        let action = |key: String, label: &'static str, action: &'static str, id: String| {
            let thread = panel.thread.clone();
            components::button(
                SharedString::from(key.clone()),
                theme,
                ButtonKind::Secondary,
                label,
            )
            .debug_selector(move || key.clone())
            .on_click(cx.listener(move |this, _, _, cx| {
                if this
                    .bot_work_panel
                    .as_ref()
                    .is_some_and(|p| p.saving.is_some())
                {
                    return;
                }
                this.store.update(cx, |s, _| {
                    s.bot_work_action(&thread, json!({"action":action,"id":id}));
                });
                cx.notify();
            }))
        };
        let skills: Vec<AnyElement> = work
            .into_iter()
            .flat_map(|w| w.skills.iter())
            .map(|skill| {
                let (edit_id, edit_name, edit_instructions) = (
                    skill.id.clone(),
                    skill.name.clone(),
                    skill.instructions.clone(),
                );
                let state = if skill.enabled {
                    tr!("Ativa", "Active")
                } else {
                    tr!(
                        "Desativada · revise antes de ativar",
                        "Disabled · review before enabling"
                    )
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded(px(radius::MD))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(skill.name.clone()))
                            .child(
                                components::button(
                                    SharedString::from(format!("skill-edit-{}", skill.id)),
                                    theme,
                                    ButtonKind::Secondary,
                                    tr!("Editar", "Edit"),
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.fill_bot_work_draft(
                                            edit_name.clone(),
                                            edit_instructions.clone(),
                                            None,
                                            Some(edit_id.clone()),
                                            window,
                                            cx,
                                        )
                                    },
                                )),
                            )
                            .child(action(
                                format!("skill-toggle-{}", skill.id),
                                if skill.enabled {
                                    tr!("Desativar", "Disable")
                                } else {
                                    tr!("Ativar", "Enable")
                                },
                                "skill_toggle",
                                skill.id.clone(),
                            ))
                            .child(action(
                                format!("skill-delete-{}", skill.id),
                                tr!("Remover", "Remove"),
                                "skill_delete",
                                skill.id.clone(),
                            )),
                    )
                    .child(muted(state.into()))
                    .child(muted(skill.instructions.clone()))
                    .into_any_element()
            })
            .collect();
        let installed: Vec<AnyElement> = work
            .into_iter()
            .flat_map(|w| w.available_skills.iter())
            .filter(|skill| work.is_none_or(|w| !w.skills.iter().any(|s| s.name == skill.name)))
            .map(|skill| {
                action(
                    format!("skill-import-{}", skill.name),
                    tr!("Adicionar", "Add"),
                    "skill_import",
                    skill.name.clone(),
                )
                .child(div().ml_1().child(skill.name.clone()))
                .into_any_element()
            })
            .collect();
        let routines: Vec<AnyElement> = work
            .into_iter()
            .flat_map(|w| w.routines.iter())
            .map(|routine| {
                let (edit_id, edit_name, edit_prompt, edit_minute) = (
                    routine.id.clone(),
                    routine.name.clone(),
                    routine.prompt.clone(),
                    routine.minute_of_day,
                );
                let next = crate::clock::local(routine.next_at, "%d/%m %H:%M").unwrap_or_default();
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded(px(radius::MD))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(format!(
                                "{} · {:02}:{:02}",
                                routine.name,
                                routine.minute_of_day / 60,
                                routine.minute_of_day % 60
                            )))
                            .child(
                                components::button(
                                    SharedString::from(format!("routine-edit-{}", routine.id)),
                                    theme,
                                    ButtonKind::Secondary,
                                    tr!("Editar", "Edit"),
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.fill_bot_work_draft(
                                            edit_name.clone(),
                                            edit_prompt.clone(),
                                            Some(edit_minute),
                                            Some(edit_id.clone()),
                                            window,
                                            cx,
                                        )
                                    },
                                )),
                            )
                            .child(action(
                                format!("routine-run-{}", routine.id),
                                tr!("Executar agora", "Run now"),
                                "run",
                                routine.id.clone(),
                            ))
                            .child(action(
                                format!("routine-toggle-{}", routine.id),
                                if routine.enabled {
                                    tr!("Pausar", "Pause")
                                } else {
                                    tr!("Retomar", "Resume")
                                },
                                "routine_toggle",
                                routine.id.clone(),
                            ))
                            .child(action(
                                format!("routine-delete-{}", routine.id),
                                tr!("Remover", "Remove"),
                                "routine_delete",
                                routine.id.clone(),
                            )),
                    )
                    .child(muted(if routine.enabled {
                        format!("{} {next}", tr!("Próxima:", "Next:"))
                    } else {
                        tr!("Pausada", "Paused").into()
                    }))
                    .child(muted(routine.prompt.clone()))
                    .into_any_element()
            })
            .collect();
        let runs: Vec<AnyElement> = work
            .into_iter()
            .flat_map(|w| w.runs.iter())
            .map(|run| {
                let date = crate::clock::local(run.scheduled_at, "%d/%m %H:%M").unwrap_or_default();
                let thread = panel.thread.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .child(div().text_size(px(12.)).child(format!(
                        "{date} · {} · {}",
                        run.name,
                        status(&run.status)
                    )))
                    .children(run.error.clone().map(muted))
                    .children(
                        run.output
                            .as_ref()
                            .filter(|s| !s.is_empty())
                            .map(|text| muted(text.chars().take(1200).collect())),
                    )
                    .when(run.turn_number.is_some(), |d| {
                        d.child(
                            components::button(
                                SharedString::from(format!("run-open-{}", run.id)),
                                theme,
                                ButtonKind::Secondary,
                                tr!("Abrir conversa", "Open chat"),
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.bot_work_panel = None;
                                    this.show_older.insert(thread.clone());
                                    this.open_bot_chat(Some(thread.clone()), cx);
                                },
                            )),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        let source = store.bot_threads.iter().find(|bot| bot.id == panel.thread);
        let targets: Vec<AnyElement> = store
            .bot_threads
            .iter()
            .filter(|bot| {
                bot.id != panel.thread
                    && source.is_some_and(|source| {
                        bot.workspace_id == source.workspace_id && bot.mode == source.mode
                    })
            })
            .map(|bot| {
                let id = bot.id.clone();
                let selector = format!("bot-delegate-{}", bot.id);
                components::button(
                    SharedString::from(selector.clone()),
                    theme,
                    ButtonKind::Primary,
                    format!("{} {}", tr!("Delegar para", "Delegate to"), bot.title),
                )
                .debug_selector(move || selector.clone())
                .when(panel.saving.is_some(), |button| button.opacity(0.4))
                .on_click(cx.listener(move |this, _, _, cx| this.submit_bot_task(Some(&id), cx)))
                .into_any_element()
            })
            .collect();
        let empty_targets = targets.is_empty();
        let (proposals, delegations): (Vec<_>, Vec<_>) = work
            .into_iter()
            .flat_map(|w| w.delegations.iter())
            .map(|delegation| {
                let date =
                    crate::clock::local(delegation.created_at, "%d/%m %H:%M").unwrap_or_default();
                let target = delegation.target_thread_id.clone();
                let proposed = delegation.status == "proposed";
                let row = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .child(div().text_size(px(12.)).child(format!(
                        "{date} · {} → {} · {}",
                        delegation.source_name,
                        delegation.target_name,
                        status(&delegation.status)
                    )))
                    .child(muted(delegation.task.clone()))
                    .children(delegation.error.clone().map(muted))
                    .children(
                        delegation
                            .output
                            .as_ref()
                            .filter(|text| !text.is_empty())
                            .map(|text| muted(text.chars().take(1200).collect())),
                    )
                    .when(proposed, |d| {
                        d.child(
                            div()
                                .flex()
                                .gap_2()
                                .child(action(
                                    format!("delegate-approve-{}", delegation.id),
                                    tr!("Aprovar e executar", "Approve and run"),
                                    "delegate_approve",
                                    delegation.id.clone(),
                                ))
                                .child(action(
                                    format!("delegate-discard-{}", delegation.id),
                                    tr!("Descartar", "Discard"),
                                    "delegate_discard",
                                    delegation.id.clone(),
                                )),
                        )
                    })
                    .when(!proposed, |d| {
                        d.child(
                            components::button(
                                SharedString::from(format!("delegation-open-{}", delegation.id)),
                                theme,
                                ButtonKind::Secondary,
                                tr!("Abrir conversa", "Open chat"),
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.bot_work_panel = None;
                                    this.show_older.insert(target.clone());
                                    this.open_bot_chat(Some(target.clone()), cx);
                                },
                            )),
                        )
                    })
                    .into_any_element();
                (proposed, row)
            })
            .partition(|(proposed, _)| *proposed);
        let code_runs: Vec<_> = work
            .into_iter()
            .flat_map(|w| w.code_runs.iter())
            .map(|run| {
                use flux_protocol::SubagentStatus::*;
                let state = match run.status {
                    Working => status("running"),
                    Completed => status("completed"),
                    Failed => status("error"),
                    Cancelled => status("cancelled"),
                };
                let task = run.task_id.clone();
                let open = format!("bot-code-open-{task}");
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .child(
                        div()
                            .text_size(px(12.))
                            .child(format!("{} · {state}", run.title)),
                    )
                    .children(
                        run.worktree_branch.clone().map(|b| {
                            muted(format!("{}: {b}", tr!("Branch local", "Local branch")))
                        }),
                    )
                    .children(run.worktree_path.clone().map(muted))
                    .children(
                        run.worktree_commit
                            .clone()
                            .map(|c| muted(format!("Commit: {c}"))),
                    )
                    .when(
                        run.status == Completed && run.worktree_commit.is_none(),
                        |d| {
                            d.child(muted(
                                tr!(
                                    "Nenhum commit novo na branch ao concluir.",
                                    "No new commit on the branch at completion."
                                )
                                .into(),
                            ))
                        },
                    )
                    .children(run.error.clone().map(muted))
                    .children(
                        run.summary
                            .as_ref()
                            .filter(|text| !text.is_empty())
                            .map(|text| muted(text.chars().take(1200).collect())),
                    )
                    .child(
                        components::button(
                            SharedString::from(open.clone()),
                            theme,
                            ButtonKind::Secondary,
                            tr!("Abrir execução", "Open run"),
                        )
                        .debug_selector(move || open.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.bot_work_panel = None;
                            this.assistant_open = false;
                            this.store.update(cx, |store, _| store.open_subagent(&task));
                            cx.notify();
                        })),
                    )
            })
            .collect();
        let empty_delegations = delegations.is_empty();
        let empty_skills = skills.is_empty();
        let empty_routines = routines.is_empty();
        let empty_runs = runs.is_empty();
        let error = panel.error.clone().or_else(|| store.bot_work_error.clone());
        let body = div().id("bot-work-scroll").flex().flex_col().gap_3().max_h(px(580.)).overflow_y_scroll()
            .children(error.map(|text|div().text_size(px(12.)).text_color(rgb(theme.bad)).child(text)))
            .when(!proposals.is_empty(), |d| d.child(heading(tr!("Propostas para revisar", "Proposals to review"))).children(proposals.into_iter().map(|(_, row)| row)))
            .child(muted(tr!("Horário local do computador. O Flux precisa estar aberto. Horários perdidos ficam no histórico; use Executar agora para retomá-los.", "Local computer time. Flux must be running. Missed schedules appear in history; use Run now to catch up.").into()))
            .child(div().flex().gap_2()
                .child(components::button("work-kind-routine",theme,if panel.routine && !panel.delegation_form {ButtonKind::Primary} else {ButtonKind::Secondary},tr!("Nova rotina diária","New daily routine"))
                    .on_click(cx.listener(|this,_,_,cx| {if let Some(p)=&mut this.bot_work_panel {p.routine=true;p.delegation_form=false;} cx.notify();})))
                .child(components::button("work-kind-skill",theme,if !panel.routine && !panel.delegation_form {ButtonKind::Primary} else {ButtonKind::Secondary},tr!("Nova skill","New skill"))
                    .on_click(cx.listener(|this,_,_,cx| {if let Some(p)=&mut this.bot_work_panel {p.routine=false;p.delegation_form=false;} cx.notify();})))
                .child(components::button("work-kind-delegate",theme,if panel.delegation_form && !panel.code_form {ButtonKind::Primary} else {ButtonKind::Secondary},tr!("Delegar tarefa","Delegate task"))
                    .debug_selector(||"work-kind-delegate".into())
                    .on_click(cx.listener(|this,_,_,cx| {if let Some(p)=&mut this.bot_work_panel {p.delegation_form=true;p.code_form=false;} cx.notify();})))
                .child(components::button("work-kind-code",theme,if panel.delegation_form && panel.code_form {ButtonKind::Primary} else {ButtonKind::Secondary},tr!("Tarefa em worktree","Task in worktree"))
                    .debug_selector(||"work-kind-code".into())
                    .on_click(cx.listener(|this,_,_,cx| {if let Some(p)=&mut this.bot_work_panel {p.delegation_form=true;p.code_form=true;} cx.notify();}))))
            .when(panel.delegation_form && !panel.code_form, |d| d
                .child(muted(tr!("Escolha um bot do mesmo projeto e com o mesmo modo de permissão. O repasse aparece no histórico dos dois bots; o destinatário executa a tarefa na própria conversa.", "Choose a bot in the same project with the same permission mode. The handoff appears in both bots' history; the recipient runs the task in its own chat.").into()))
                .child(Textarea::new(&panel.delegation_task))
                .child(div().flex().flex_wrap().gap_2().children(targets))
                .when(empty_targets, |d| d.child(muted(tr!("Nenhum outro bot compatível. Configure outro bot no mesmo projeto e com as mesmas permissões.", "No compatible bot. Set up another bot in the same project with the same permissions.").into()))))
            .when(panel.delegation_form && panel.code_form, |d| d
                .child(muted(tr!("Cria uma branch local a partir do último commit do projeto. Alterações não commitadas da cópia principal ficam de fora. O Flux não faz push nem abre PR.", "Starts a local branch from the project's latest commit. Uncommitted changes in the main checkout are not copied. Flux does not push or open a PR.").into()))
                .child(Textarea::new(&panel.delegation_task))
                .child(components::button("bot-code-run",theme,ButtonKind::Primary,tr!("Executar em worktree","Run in worktree"))
                    .debug_selector(||"bot-code-run".into())
                    .when(panel.saving.is_some(),|b|b.opacity(0.4))
                    .on_click(cx.listener(|this,_,_,cx|this.submit_bot_task(None,cx)))))
            .when(!code_runs.is_empty(), |d| d.child(heading(tr!("Tarefas em worktree", "Worktree tasks"))).children(code_runs))
            .when(!panel.delegation_form, |d| d
            .child(muted(tr!("A rotina usa o projeto e as permissões atuais deste bot.", "Routines use this bot's current project and permissions.").into()))
            .when(panel.routine && panel.edit.is_none(),|d|d.child(components::button("bot-work-digest",theme,ButtonKind::Secondary,tr!("Usar modelo: Resumo do dia","Use template: Daily digest"))
                .on_click(cx.listener(|this,_,window,cx|this.fill_bot_work_draft(tr!("Resumo do dia","Daily digest").into(),tr!("Revise as mudanças de git desde o último relatório: commits, arquivos alterados e pendências verificáveis. Entregue um relatório curto nesta conversa, com fontes e o que precisa da minha atenção. Não altere arquivos, não faça commits nem publique nada.","Review git changes since the last report: commits, changed files and verifiable pending work. Deliver a short report in this chat, with sources and what needs my attention. Do not change files, commit or publish anything.").into(),Some(540),None,window,cx)))))
            .when(panel.edit.is_some(),|d|d.child(muted(tr!("Editando tarefa existente", "Editing existing task").into())))
            .child(Input::new(&panel.name))
            .child(Textarea::new(&panel.instructions))
            .when(panel.routine,|d|d.child(muted(tr!("Todos os dias às (HH:MM)", "Every day at (HH:MM)").into())).child(Input::new(&panel.time)))
            .child(components::button("bot-work-save",theme,ButtonKind::Primary,tr!("Salvar","Save"))
                .debug_selector(||"bot-work-save".into())
                .when(panel.saving.is_some(),|b|b.opacity(0.4))
                .on_click(cx.listener(|this,_,_,cx|this.save_bot_work_form(cx)))))
            .child(heading(tr!("Skills deste bot","This bot's skills"))).children(skills)
            .when(empty_skills,|d|d.child(muted(tr!("Crie uma skill acima ou ensine uma tarefa na conversa e peça para salvá-la como skill.", "Create a skill above or teach a task in chat and ask to save it as a skill.").into())))
            .when(!installed.is_empty(),|d|d.child(muted(tr!("Skills instaladas disponíveis neste projeto", "Installed skills available in this project").into())).child(div().flex().flex_wrap().gap_1().children(installed)))
            .child(heading(tr!("Rotinas","Routines"))).children(routines)
            .when(empty_routines,|d|d.child(muted(tr!("Nenhuma rotina. Comece com um resumo diário do projeto.", "No routines. Start with a daily project digest.").into())))
            .child(heading(tr!("Repasses entre bots","Bot handoffs"))).children(delegations.into_iter().map(|(_, row)| row))
            .when(empty_delegations,|d|d.child(muted(tr!("Nenhum repasse recebido ou enviado.", "No incoming or outgoing handoffs.").into())))
            .child(heading(tr!("Execuções e entregas","Runs and deliverables"))).children(runs)
            .when(empty_runs,|d|d.child(muted(tr!("Nenhuma execução ainda. Use Executar agora para testar uma rotina.", "No runs yet. Use Run now to test a routine.").into())));
        Some(
            backdrop("bot-work-backdrop")
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.bot_work_panel = None;
                        cx.notify();
                    }),
                )
                .child(
                    dialog("bot-work-panel", theme, 740.)
                        .gap_3()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(heading(tr!("Trabalho do bot", "Bot work")))
                                .child(
                                    components::button(
                                        "bot-work-close",
                                        theme,
                                        ButtonKind::Secondary,
                                        tr!("Fechar", "Close"),
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.bot_work_panel = None;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        )
                        .child(body),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn daily_time_requires_a_valid_clock_time() {
        assert_eq!(super::minute("09:30"), Some(570));
        assert_eq!(super::minute("23:59"), Some(1439));
        for input in ["24:00", "09:60", "noon", "-1:30", "12:30:00"] {
            assert_eq!(super::minute(input), None);
        }
    }
}
