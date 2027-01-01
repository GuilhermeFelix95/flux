//! Ações da interface: painéis, cartões, menus e janelas.

use super::*;

impl Shell {
    pub(super) fn agent_window_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread = self.agent_window.clone()?;
        let info = self
            .store
            .read(cx)
            .subagents
            .values()
            .flatten()
            .find(|a| a.child_thread_id == thread)
            .cloned()?;
        let body = self.thread_chat(&thread, |_| {}, cx);
        Some(crate::blocks::subagent::agent_window(
            &info,
            body,
            self.agent_window_closing,
            self.agent_window_anim,
            self.theme,
            cx,
        ))
    }

    /// Conversa que recebe colar, ditado e atalhos: a janela aberta vem primeiro.
    pub(super) fn chat_target(&self, cx: &App) -> Option<String> {
        if let Some(thread) = &self.agent_window {
            return Some(thread.clone());
        }
        if self.assistant_open {
            self.page_thread(self.store.read(cx))
        } else {
            self.store.read(cx).focused.clone()
        }
    }

    pub(crate) fn ask_rewind(&mut self, thread_id: String, turn: u32, cx: &mut Context<Self>) {
        self.confirm_anim += 1;
        self.confirm = Some(ConfirmModal {
            title: tr!(
                "Voltar para antes desta mensagem?",
                "Go back to before this message?"
            ),
            detail: tr!(
                "Esta mensagem e tudo o que veio depois saem da conversa, e os arquivos voltam ao estado anterior. O texto retorna ao campo para você editar.",
                "This message and everything after it leave the chat, and files return to their previous state. The text goes back to the input for you to edit."
            ),
            confirm_label: tr!("Voltar", "Go back"),
            destructive: true,
            action: ConfirmAction::Rewind { thread_id, turn },
        });
        cx.notify();
    }

    pub(crate) fn ask_revert(&mut self, thread_id: String, turn: u32, cx: &mut Context<Self>) {
        self.confirm_anim += 1;
        self.confirm = Some(ConfirmModal {
            title: tr!(
                "Desfazer os arquivos deste turno?",
                "Undo this turn's files?"
            ),
            detail: tr!(
                "Os arquivos do workspace voltarão ao estado anterior. Um checkpoint de segurança é criado antes.",
                "Workspace files will return to their previous state. A safety checkpoint is created first."
            ),
            confirm_label: tr!("Voltar", "Revert"),
            destructive: false,
            action: ConfirmAction::Revert { thread_id, turn },
        });
        cx.notify();
    }

    pub(crate) fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.vault_open = false;
        self.vault_clear_pending = true;
        self.settings_open = true;
        self.settings_anim = self.settings_anim.wrapping_add(1);
        self.store.update(cx, |s, _| {
            s.github_page_open = self.settings_section == SettingsSection::Plugins;
            s.plugin_reload();
            s.load_reserve();
        });
        if self.settings_section == SettingsSection::Plugins {
            self.store.update(cx, |s, _| s.github_check());
        }
        cx.notify();
    }

    pub(crate) fn open_updates(&mut self, cx: &mut Context<Self>) {
        self.updater.update(cx, |u, cx| {
            u.notice = false;
            cx.notify();
        });
        self.open_settings(cx);
        self.set_settings_section(SettingsSection::Updates, cx);
    }

    /// Fecha o app; o processo de reinício abre a versão recém-instalada.
    pub(crate) fn restart_for_update(&mut self, cx: &mut Context<Self>) {
        if self.store.read(cx).has_unsaved_drafts() {
            return;
        }
        match crate::update::spawn_relaunch() {
            Ok(()) => cx.quit(),
            Err(error) => self.updater.update(cx, |u, cx| {
                u.task = crate::update::Task::Failed(trf!(
                    "Não foi possível reiniciar ({error}). Feche e abra o Flux.",
                    "Could not restart ({error}). Close and reopen Flux."
                ));
                cx.notify();
            }),
        }
    }

    /// Fecha na hora: uma animação de saída atrasaria a volta ao chat.
    pub(crate) fn close_settings(&mut self, cx: &mut Context<Self>) {
        if !self.settings_open {
            return;
        }
        self.settings_open = false;
        self.store.update(cx, |s, cx| {
            s.github_page_open = false;
            s.close_login_terminal(cx);
        });
        cx.notify();
    }

    pub(crate) fn open_usage(&mut self, cx: &mut Context<Self>) {
        self.usage_open = true;
        self.usage_closing = false;
        self.usage_close_gen = self.usage_close_gen.wrapping_add(1);
        self.usage_anim = self.usage_anim.wrapping_add(1);
        self.usage_closed_at = None;
        self.store.update(cx, |s, cx| s.refresh_usage(false, cx));
        cx.notify();
    }

    pub(crate) fn close_usage(&mut self, cx: &mut Context<Self>) {
        if !self.usage_open || self.usage_closing {
            return;
        }
        self.usage_closing = true;
        self.usage_anim = self.usage_anim.wrapping_add(1);
        self.usage_close_gen = self.usage_close_gen.wrapping_add(1);
        self.usage_closed_at = Some(Instant::now());
        let close_gen = self.usage_close_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::CLOSE_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.usage_close_gen == close_gen {
                    this.usage_open = false;
                    this.usage_closing = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn open_new_menu(&mut self, cx: &mut Context<Self>) {
        self.new_open = true;
        self.new_closing = false;
        self.new_close_gen = self.new_close_gen.wrapping_add(1);
        self.new_cli_step = false;
        self.new_anim = self.new_anim.wrapping_add(1);
        self.new_closed_at = None;
        cx.notify();
    }

    pub(crate) fn close_new_menu(&mut self, cx: &mut Context<Self>) {
        if !self.new_open || self.new_closing {
            return;
        }
        self.new_closing = true;
        self.new_anim = self.new_anim.wrapping_add(1);
        self.new_close_gen = self.new_close_gen.wrapping_add(1);
        self.new_closed_at = Some(Instant::now());
        let close_gen = self.new_close_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::DURATION_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.new_close_gen == close_gen {
                    this.new_open = false;
                    this.new_closing = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Com o painel lateral aberto ou a tela dividida, o card cobriria a conversa.
    pub(super) fn diff_card_cramped(&self, cx: &App) -> bool {
        (self.review_open && !self.review_closing) || self.store.read(cx).visible().len() > 1
    }

    /// Fechado pelo usuário ou sem espaço: só a pílula do cabeçalho aparece.
    pub(super) fn diff_card_minimized(&self, cx: &App) -> bool {
        self.diff_card_cramped(cx) || (!self.prefs.diff_card_open && !self.diff_card_closing)
    }

    pub(crate) fn toggle_diff_card_minimized(&mut self, cx: &mut Context<Self>) {
        if self.diff_card_cramped(cx) {
            if self.store.read(cx).visible().len() > 1 {
                self.open_diff_modal(None, cx);
                return;
            }
            // O card volta no lugar do painel lateral.
            self.close_review(cx);
            self.prefs.diff_card_open = false;
        }
        self.prefs.diff_card_open = !self.prefs.diff_card_open;
        self.prefs.save();
        self.diff_card_closing = !self.prefs.diff_card_open;
        self.diff_card_anim = self.diff_card_anim.wrapping_add(1);
        if self.diff_card_closing {
            let anim = self.diff_card_anim;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(motion::DURATION_MS))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.diff_card_anim == anim {
                        this.diff_card_closing = false;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(crate) fn ask_remove_worktree(&mut self, id: String, cx: &mut Context<Self>) {
        self.env_card_open = false;
        self.confirm_anim += 1;
        self.confirm = Some(ConfirmModal {
            title: tr!("Remover esta worktree?", "Remove this worktree?"),
            detail: tr!(
                "O diretório da worktree e alterações não commitadas nela serão removidos. A branch Git permanece no repositório.",
                "The worktree directory and its uncommitted changes will be removed. The Git branch stays in the repository."
            ),
            confirm_label: tr!("Remover", "Remove"),
            destructive: true,
            action: ConfirmAction::RemoveWorkspace(id),
        });
        cx.notify();
    }

    pub(crate) fn close_env_card(&mut self, cx: &mut Context<Self>) {
        self.env_card_open = false;
        self.env_closed_at = Some(std::time::Instant::now());
        cx.notify();
    }

    pub(crate) fn toggle_env_card(&mut self, cx: &mut Context<Self>) {
        let just_closed = self
            .env_closed_at
            .take()
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(400));
        if just_closed && !self.env_card_open {
            return;
        }
        self.env_card_open = !self.env_card_open;
        if self.env_card_open {
            self.env_card_anim += 1;
            self.store.update(cx, |s, _| {
                if let Some(project) = s.focused_project() {
                    // A primeira mostra o que já se sabe, sem esperar a rede.
                    s.refresh_branches(project.clone());
                    s.fetch_branches(project);
                }
            });
        }
        cx.notify();
    }

    /// Chave Worktree de uma conversa vazia. Desligar volta à pasta do projeto;
    /// ligar só mostra as branches, e a pasta muda quando uma é escolhida.
    pub(crate) fn toggle_worktree(
        &mut self,
        thread_id: &str,
        isolated: bool,
        cx: &mut Context<Self>,
    ) {
        if isolated {
            self.worktree_pick = None;
            self.store
                .update(cx, |s, _| s.set_thread_branch(thread_id, None));
        } else if self.worktree_pick.take().as_deref() != Some(thread_id) {
            self.worktree_pick = Some(thread_id.to_owned());
        }
        cx.notify();
    }

    pub(crate) fn choose_branch(
        &mut self,
        thread_id: &str,
        project_id: &str,
        branch: String,
        cx: &mut Context<Self>,
    ) {
        self.env_card_open = false;
        self.worktree_pick = None;
        let setup = self.prefs.worktree_setup.get(project_id).cloned();
        self.store.update(cx, |s, _| {
            s.pending_setup = setup;
            s.set_thread_branch(thread_id, Some(branch));
        });
        cx.notify();
    }

    /// Vai para outro local do projeto (principal ou worktree).
    pub(crate) fn open_place(&mut self, id: String, cx: &mut Context<Self>) {
        self.env_card_open = false;
        self.store.update(cx, |s, cx| {
            s.select_workspace(Some(id.clone()), cx);
            let talked = s
                .threads
                .iter()
                .any(|t| t.workspace_id == id && !s.bot_threads.iter().any(|b| b.id == t.id));
            if !talked {
                s.new_default_thread();
            }
        });
        cx.notify();
    }

    pub(crate) fn open_diff_modal(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        self.diff_modal_open = true;
        self.diff_modal_closing = false;
        self.diff_modal_close_gen = self.diff_modal_close_gen.wrapping_add(1);
        self.diff_modal_anim = self.diff_modal_anim.wrapping_add(1);
        self.store.update(cx, |s, _| {
            // Abre na branch inteira; o cartão do ambiente segue contando o não enviado.
            s.review_branch = true;
            s.refresh_review();
            if path.is_some() {
                s.select_diff_file(path);
            }
        });
        cx.notify();
    }

    pub(crate) fn close_diff_modal(&mut self, cx: &mut Context<Self>) {
        if !self.diff_modal_open || self.diff_modal_closing {
            return;
        }
        self.diff_modal_closing = true;
        self.line_note = None;
        self.store.update(cx, |s, _| {
            s.select_diff_file(None);
            s.set_review_branch(false);
        });
        self.diff_modal_anim = self.diff_modal_anim.wrapping_add(1);
        self.diff_modal_close_gen = self.diff_modal_close_gen.wrapping_add(1);
        let close_gen = self.diff_modal_close_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::DURATION_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.diff_modal_close_gen == close_gen {
                    this.diff_modal_open = false;
                    this.diff_modal_closing = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Ao mudar de projeto, o painel direito volta como aquele projeto o deixou.
    pub(super) fn sync_panel_project(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.store.read(cx).focused_project() else {
            return;
        };
        if self.panel_project.as_ref() == Some(&project) {
            return;
        }
        // Preferências antigas tinham um estado só: vale para o primeiro projeto.
        let legacy =
            self.panel_project.is_none() && self.prefs.panel_open.is_empty() && self.review_open;
        let open = self
            .prefs
            .panel_open
            .get(&project)
            .copied()
            .unwrap_or(legacy);
        self.panel_project = Some(project);
        self.review_open = open;
        self.review_opening = false;
        self.review_closing = false;
        self.review_animate = false;
        self.review_open_gen = self.review_open_gen.wrapping_add(1);
        self.review_close_gen = self.review_close_gen.wrapping_add(1);
    }

    /// Guarda a escolha de abrir ou fechar no projeto em foco.
    fn remember_panel(&mut self, open: bool, cx: &App) {
        if let Some(project) = self.store.read(cx).focused_project() {
            self.panel_project = Some(project.clone());
            self.prefs.panel_open.insert(project, open);
        }
    }

    pub(crate) fn open_review(&mut self, cx: &mut Context<Self>) {
        self.remember_panel(true, cx);
        self.review_open = true;
        self.review_opening = true;
        self.review_open_gen = self.review_open_gen.wrapping_add(1);
        let open_gen = self.review_open_gen;
        self.review_closing = false;
        self.review_close_gen = self.review_close_gen.wrapping_add(1);
        self.review_anim = self.review_anim.wrapping_add(1);
        self.review_animate = true;
        let is_browser = self.current_right_panel_mode(cx) == RightPanelMode::Browser;
        let settings_open = self.settings_open;
        self.store.update(cx, |s, _| {
            if is_browser && !settings_open {
                s.browser.dismissed = false;
                s.set_browser_watching(true);
            }
            s.refresh_review();
        });
        self.persist_prefs(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::PANEL_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.review_open_gen == open_gen {
                    this.review_opening = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn close_review(&mut self, cx: &mut Context<Self>) {
        if !self.review_open || self.review_closing {
            return;
        }
        let was_browser = self.current_right_panel_mode(cx) == RightPanelMode::Browser;
        self.remember_panel(false, cx);
        self.right_panel_picker_for = None;
        self.browser_temp_for = None;
        self.review_opening = false;
        self.review_open_gen = self.review_open_gen.wrapping_add(1);
        self.review_closing = true;
        self.review_anim = self.review_anim.wrapping_add(1);
        self.review_animate = true;
        self.review_close_gen = self.review_close_gen.wrapping_add(1);
        let close_gen = self.review_close_gen;
        self.store.update(cx, |s, _| {
            if was_browser {
                s.browser.dismissed = true;
            }
            s.set_browser_watching(false);
            s.sync_sidebar_terminal(false);
        });
        self.prefs.review_open = false;
        self.prefs.save();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::PANEL_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.review_close_gen == close_gen {
                    this.review_open = false;
                    this.review_closing = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn set_settings_section(
        &mut self,
        section: SettingsSection,
        cx: &mut Context<Self>,
    ) {
        if self.settings_section != section {
            self.settings_section = section;
            self.settings_section_anim += 1;
            self.store.update(cx, |s, _| {
                s.github_page_open = section == SettingsSection::Plugins
            });
            if section == SettingsSection::Plugins {
                self.store.update(cx, |s, _| {
                    s.plugin_reload();
                    s.github_check();
                });
            }
            cx.notify();
        }
    }

    pub(super) fn persist_prefs(&mut self, cx: &Context<Self>) {
        let store = self.store.read(cx);
        self.prefs.collapsed = self.collapsed;
        self.prefs.sidebar_width = Some(self.sidebar_width);
        self.prefs.review_open = self.review_open && !self.review_closing;
        self.prefs.review_width = Some(self.review_width);
        self.prefs.review_place = Some(self.review_place.as_str().into());
        self.prefs.review_height = Some(self.review_height);
        self.prefs.sidebar_side = Some(self.sidebar_side.as_str().into());
        self.prefs.tabbar_edge = Some(self.tabbar_edge.as_str().into());
        self.prefs.split = store.pane_count > 1;
        self.prefs.pane_count = store.pane_count;
        self.prefs.pane_slots = store.pane_slots.clone();
        self.prefs.places = store.places.clone();
        self.prefs.open_blocks = store.open_blocks.clone();
        self.prefs.workspace = store.workspace.clone();
        self.prefs.active = store
            .active
            .clone()
            .or_else(|| store.preferred_active.clone());
        self.prefs.active_orchestrator = store.preferred_orchestrator.clone();
        self.prefs.thread_orchestrators = store.thread_orchestrators.clone().into_iter().collect();
        self.prefs.right_panel_modes = self.right_panel_modes.clone();
        self.prefs.sidebar_terminals = store.sidebar_terminals.clone();
        self.prefs.assistant_thread_id = store.assistant_thread_id.clone();
        self.prefs.memory_context_opt_in = store.memory_enabled;
        self.prefs.save();
    }

    pub(crate) fn open_workspace_file(
        &mut self,
        ws_id: String,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.assistant_open = false;
        self.memory_open = false;
        self.vault_open = false;
        self.vault_form.clear_secret(window, cx);
        self.store.update(cx, |s, cx| {
            s.select_workspace(Some(ws_id), cx);
            s.open_file(path);
        });
        self.set_right_panel_mode(RightPanelMode::Files, window, cx);
        self.sync_panel_project(cx);
        if !self.review_open {
            self.toggle_review(cx);
        }
        cx.notify();
    }

    pub(crate) fn submit_new_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.memory_input.read(cx).value().to_string();
        if content.trim().is_empty() {
            return;
        }
        let project_id = match self.memory_scope {
            MemoryScope::Global => None,
            MemoryScope::Project => self.store.read(cx).focused_project(),
        };
        if self.memory_scope == MemoryScope::Project && project_id.is_none() {
            return;
        }
        let scope = self.memory_scope;
        self.store.update(cx, |s, _| {
            s.create_memory(scope, project_id, content, true);
        });
        self.memory_input.update(cx, |inp, cx| {
            inp.set_value("", window, cx);
        });
        cx.notify();
    }

    pub(crate) fn submit_new_vault_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.vault_form.name.read(cx).value().trim().to_owned();
        let destination = self
            .vault_form
            .destination
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let command_raw = self.vault_form.command.read(cx).value().to_string();
        let field_name = self
            .vault_form
            .field_name
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let mut field_value = self.vault_form.field_value.read(cx).value().to_string();
        self.vault_form.clear_secret(window, cx);

        if name.is_empty()
            || destination.is_empty()
            || field_name.is_empty()
            || field_value.is_empty()
        {
            crate::blocks::credentials::zeroize_string(&mut field_value);
            self.vault_form.local_error = Some(
                tr!(
                    "Preencha nome, destino, nome do campo e valor secreto.",
                    "Fill in name, destination, field name and secret value."
                )
                .into(),
            );
            cx.notify();
            return;
        }
        let command = match vault::parse_command_argv(&command_raw) {
            Ok(cmd) => cmd,
            Err(err) => {
                crate::blocks::credentials::zeroize_string(&mut field_value);
                self.vault_form.local_error = Some(err);
                cx.notify();
                return;
            }
        };
        let scope = self.vault_form.scope;
        let project_id = if scope == MemoryScope::Project {
            let pid = self.store.read(cx).focused_project();
            if pid.is_none() {
                crate::blocks::credentials::zeroize_string(&mut field_value);
                self.vault_form.local_error = Some(
                    tr!(
                        "Selecione um projeto antes de cadastrar no escopo Projeto.",
                        "Select a project before adding to Project scope."
                    )
                    .into(),
                );
                cx.notify();
                return;
            }
            pid
        } else {
            None
        };
        let providers = self.vault_form.providers.clone();
        let policy = self.vault_form.policy;
        if providers.is_empty() {
            crate::blocks::credentials::zeroize_string(&mut field_value);
            self.vault_form.local_error = Some(
                tr!(
                    "Selecione ao menos um provedor permitido.",
                    "Select at least one allowed provider."
                )
                .into(),
            );
            cx.notify();
            return;
        }
        self.vault_form.reset_after_submit(window, cx);
        self.store.update(cx, |s, _| {
            s.create_vault_entry(
                name,
                scope,
                project_id,
                providers,
                destination,
                command,
                field_name,
                field_value,
                policy,
            );
        });
        cx.notify();
    }

    /// Há painel lateral? Na área de bots ele só existe na conversa de um deles.
    pub(super) fn side_shown(&self) -> bool {
        if self.settings_open {
            false
        } else if self.assistant_open {
            self.bot_chat_open && self.bot_browser_open
        } else {
            self.review_open
        }
    }

    pub(super) fn current_right_panel_mode(&self, cx: &App) -> RightPanelMode {
        if self.assistant_open && !self.settings_open {
            return RightPanelMode::Browser;
        }
        let project_id = self.store.read(cx).focused_project();
        resolve_mode(
            &self.right_panel_modes,
            project_id.as_deref(),
            self.right_panel_picker_for.as_deref(),
            self.browser_temp_for.as_deref(),
            self.fallback_right_mode,
        )
    }

    pub(super) fn right_panel_visible_on_top(&self, cx: &App) -> bool {
        if !self.side_shown() || (self.review_closing && !self.assistant_open) {
            return false;
        }
        let place = self.review_place.dock_place();
        let store = self.store.read(cx);
        match store.dock_active.get(&place) {
            None => true,
            Some(active_id) => !store.docked(place).iter().any(|b| &b.id == active_id),
        }
    }

    pub(crate) fn open_pin(
        &mut self,
        thread: &str,
        pin: &crate::state::Pin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.store.read(cx).thread_workspace(thread) else {
            return;
        };
        match pin.kind.as_str() {
            "url" => self
                .store
                .update(cx, |store, cx| store.open_url(&pin.value, cx)),
            "file" => self.open_workspace_file(workspace, pin.value.clone(), window, cx),
            "command" => self.store.update(cx, |store, _| {
                store.command_terminal(&workspace, pin.value.clone())
            }),
            _ => {}
        }
    }

    pub(crate) fn open_chat_link(
        &mut self,
        target: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(found) = crate::chat_links::target(target) {
            self.open_mention(found, window, cx);
            return;
        }
        let path = std::path::Path::new(target);
        let url = if path.is_absolute() {
            url::Url::from_file_path(path).ok()
        } else {
            url::Url::parse(target).ok()
        };
        let Some(url) = url else { return };
        if let Some(path) = attachments::local_image_path(url.as_str())
            && let Ok(mut attachment) = attachments::from_file_path(&path, &[])
        {
            if let Some(name) = path.file_name() {
                attachment.label = name.to_string_lossy().into_owned();
            }
            self.preview_attachment = Some(attachment);
            cx.notify();
            return;
        }

        self.store
            .update(cx, |store, cx| store.open_url(url.as_str(), cx));
    }

    /// Arquivo no editor do Flux; PR e commit no endereço do repositório.
    fn open_mention(
        &mut self,
        found: crate::chat_links::Target<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::chat_links::Target;
        let store = self.store.read(cx);
        let page = match found {
            Target::File(path) => {
                if let Some(workspace) = store.focused_workspace() {
                    let path = path.to_owned();
                    self.open_workspace_file(workspace, path, window, cx);
                }
                return;
            }
            Target::Pr(number) => format!("pull/{number}"),
            Target::Commit(hash) => format!("commit/{hash}"),
        };
        let web = store
            .git_panel()
            .and_then(|panel| panel.flow.as_ref()?.web_url.clone());
        if let Some(web) = web {
            self.store
                .update(cx, |store, cx| store.open_url(&format!("{web}/{page}"), cx));
        }
    }

    pub(super) fn set_right_panel_mode(
        &mut self,
        mode: RightPanelMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project_id = self.store.read(cx).focused_project();
        match mode {
            RightPanelMode::Picker => {
                self.browser_temp_for = None;
                if let Some(pid) = project_id {
                    self.right_panel_picker_for = Some(pid);
                } else {
                    self.fallback_right_mode = RightPanelMode::Picker;
                }
                self.store.update(cx, |s, _| {
                    s.set_browser_watching(false);
                    s.sync_sidebar_terminal(false);
                });
                window.focus(&self.right_panel_focus.pick_files, cx);
            }
            RightPanelMode::Files | RightPanelMode::Browser | RightPanelMode::Terminal => {
                self.right_panel_picker_for = None;
                self.browser_temp_for = None;
                if let Some(pid) = project_id {
                    self.right_panel_modes.insert(pid, mode.as_str().into());
                } else {
                    self.fallback_right_mode = mode;
                }
                self.persist_prefs(cx);
                match mode {
                    RightPanelMode::Files => {
                        let has_editable = self.store.read(cx).has_editable_file();
                        self.store.update(cx, |s, _| {
                            s.set_browser_watching(false);
                            s.sync_sidebar_terminal(false);
                            s.ensure_files();
                        });
                        if has_editable {
                            let fh = self.file_editor.read(cx).focus_handle(cx);
                            window.focus(&fh, cx);
                        } else {
                            let fh = self.file_search.read(cx).focus_handle(cx);
                            window.focus(&fh, cx);
                        }
                    }
                    RightPanelMode::Browser => {
                        let (live, url_empty) = self.store.update(cx, |s, _| {
                            s.sync_sidebar_terminal(false);
                            s.browser.dismissed = false;
                            let live = s.browser_live();
                            if live {
                                s.open_browser();
                                s.browser.panel_requested = false;
                            }
                            (live, s.browser.url.trim().is_empty())
                        });
                        if live {
                            if url_empty {
                                let fh = self.browser_url.read(cx).focus_handle(cx);
                                window.focus(&fh, cx);
                            } else {
                                window.focus(&self.browser_focus, cx);
                            }
                        } else {
                            window.focus(&self.right_panel_focus.br_settings, cx);
                        }
                    }
                    RightPanelMode::Terminal => {
                        self.store.update(cx, |s, _| {
                            s.set_browser_watching(false);
                            s.sync_sidebar_terminal(true);
                        });
                        window.focus(&self.sidebar_terminal_focus, cx);
                    }
                    RightPanelMode::Picker => {}
                }
            }
        }
        cx.notify();
    }

    pub(super) fn restart_sidebar_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = self.store.read(cx).focused_workspace();
        if let Some(ws_id) = ws {
            self.store
                .update(cx, |s, _| s.restart_sidebar_terminal(&ws_id));
            window.focus(&self.sidebar_terminal_focus, cx);
            cx.notify();
        }
    }

    pub(super) fn sync_right_panel_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_panel_project(cx);
        let (panel_req, temp_req, close_req) = self.store.update(cx, |s, _| {
            let p = s.browser.panel_requested;
            s.browser.panel_requested = false;
            let t = s.browser.temp_requested;
            s.browser.temp_requested = false;
            let c = s.browser.close_requested;
            s.browser.close_requested = false;
            (p, t, c)
        });
        if self.assistant_open && !self.settings_open {
            // Na área de bots o pedido vale só para o painel deles.
            if panel_req || temp_req {
                self.bot_browser_open = true;
            } else if close_req {
                self.bot_browser_open = false;
            }
        } else if panel_req {
            self.right_panel_picker_for = None;
            self.browser_temp_for = None;
            if let Some(pid) = self.store.read(cx).focused_project() {
                self.right_panel_modes
                    .insert(pid, RightPanelMode::Browser.as_str().into());
            } else {
                self.fallback_right_mode = RightPanelMode::Browser;
            }
            let place = self.review_place.dock_place();
            self.store.update(cx, |s, _| {
                s.dock_active.remove(&place);
                s.sync_sidebar_terminal(false);
            });
            self.review_open = true;
            self.review_opening = false;
            self.review_closing = false;
            self.review_close_gen = self.review_close_gen.wrapping_add(1);
            self.review_animate = false;
            self.remember_panel(true, cx);
            self.persist_prefs(cx);
        } else if temp_req {
            // Abertura disparada por `@flux-browser` não sobrescreve `right_panel_modes` do projeto.
            self.right_panel_picker_for = None;
            if let Some(pid) = self.store.read(cx).focused_project() {
                self.browser_temp_for = Some(pid);
            } else {
                self.fallback_right_mode = RightPanelMode::Browser;
            }
            let place = self.review_place.dock_place();
            self.store.update(cx, |s, _| {
                s.dock_active.remove(&place);
                s.sync_sidebar_terminal(false);
            });
            self.review_open = true;
            self.review_opening = false;
            self.review_closing = false;
            self.review_close_gen = self.review_close_gen.wrapping_add(1);
            self.review_animate = false;
        } else if close_req
            && self.review_open
            && self.current_right_panel_mode(cx) == RightPanelMode::Browser
        {
            self.review_open = false;
            self.review_opening = false;
            self.review_closing = false;
            self.right_panel_picker_for = None;
            self.browser_temp_for = None;
            self.review_close_gen = self.review_close_gen.wrapping_add(1);
            self.remember_panel(false, cx);
            self.prefs.review_open = false;
            self.prefs.save();
        }

        // Bot sem os logins navega como visitante: é essa a tela que o painel mostra.
        let guest = self.assistant_open
            && !self.settings_open
            && self.page_thread(self.store.read(cx)).is_some_and(|id| {
                self.store.read(cx).bot_access.get(&id).copied().flatten() != Some(true)
            });
        self.store.update(cx, |s, _| s.set_browser_guest(guest));
        let on_top = self.right_panel_visible_on_top(cx);
        let mode = self.current_right_panel_mode(cx);
        let wants_browser = on_top && mode == RightPanelMode::Browser;
        let wants_terminal = on_top && mode == RightPanelMode::Terminal;
        self.store.update(cx, |s, _| {
            if wants_browser && s.browser_live() {
                s.browser.dismissed = false;
            }
            s.set_browser_watching(wants_browser);
            s.sync_sidebar_terminal(wants_terminal);
        });

        // Devolve o foco para o palco quando a superfície focada do painel direito fica oculta.
        let files_active = on_top && mode == RightPanelMode::Files;
        let browser_active = wants_browser;
        let term_active = wants_terminal;
        let picker_active = on_top && mode == RightPanelMode::Picker;
        let stale_files_focus = !files_active
            && (self
                .file_editor
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
                || self
                    .save_as_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                || self
                    .file_search
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window));
        let browser_live = self.store.read(cx).browser_live();
        let unmounted_browser_live = browser_active
            && browser_live
            && self.right_panel_focus.is_browser_unavail_focused(window);
        let unmounted_browser_unavail = browser_active
            && !browser_live
            && (self.browser_focus.is_focused(window)
                || self
                    .browser_url
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window));
        let stale_browser_focus = !browser_active
            && (self.browser_focus.is_focused(window)
                || self
                    .browser_url
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                || self.right_panel_focus.is_browser_unavail_focused(window));
        let stale_term_focus = !term_active && self.sidebar_terminal_focus.is_focused(window);
        let stale_picker_focus = !picker_active && self.right_panel_focus.is_picker_focused(window);
        let settings_general_active =
            self.settings_open && self.settings_section == SettingsSection::General;
        let stale_settings_rm_focus =
            !settings_general_active && self.reduced_motion_focus.is_focused(window);
        if unmounted_browser_live {
            if self.store.read(cx).browser.url.trim().is_empty() {
                let fh = self.browser_url.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            } else {
                window.focus(&self.browser_focus, cx);
            }
        } else if unmounted_browser_unavail {
            window.focus(&self.right_panel_focus.br_settings, cx);
        } else if stale_files_focus
            || stale_browser_focus
            || stale_term_focus
            || stale_picker_focus
            || stale_settings_rm_focus
        {
            window.focus(&self.focus, cx);
        } else if files_active
            && !self
                .store
                .read(cx)
                .active_draft()
                .is_some_and(|d| d.save_as_open)
            && self
                .save_as_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            if self.store.read(cx).has_editable_file() {
                let fh = self.file_editor.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            } else {
                let fh = self.file_search.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            }
        } else if files_active
            && !self.store.read(cx).has_editable_file()
            && self
                .file_editor
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        {
            let fh = self.file_search.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
        }
    }

    pub(crate) fn toggle_review(&mut self, cx: &mut Context<Self>) {
        // Sob Configurações, fecha Configurações (limpando login_terminal) e mostra o painel direito.
        if self.settings_open {
            self.close_settings(cx);
            let place = self.review_place.dock_place();
            self.store.update(cx, |s, _| s.dock_active.remove(&place));
            self.open_review(cx);
            return;
        }
        if self.assistant_open {
            let place = self.review_place.dock_place();
            let covered = self.store.update(cx, |s, _| s.dock_active.remove(&place));
            self.bot_browser_open = !self.bot_browser_open || covered.is_some();
            cx.notify();
            return;
        }
        // Com um painel à frente na mesma borda, ou quando autoaberto em outro projeto,
        // abre o painel persistente no projeto atual em vez de fechar.
        let place = self.review_place.dock_place();
        let covered = self.store.update(cx, |s, _| s.dock_active.remove(&place));
        if !self.review_open || self.review_closing || covered.is_some() {
            self.open_review(cx);
        } else {
            self.close_review(cx);
        }
    }

    pub(crate) fn close_palette(&mut self, cx: &mut Context<Self>) {
        if !self.palette_open || self.palette_closing {
            return;
        }
        self.palette_closing = true;
        self.palette_anim = self.palette_anim.wrapping_add(1);
        self.palette_close_gen = self.palette_close_gen.wrapping_add(1);
        let close_gen = self.palette_close_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(motion::DURATION_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.palette_close_gen == close_gen {
                    this.palette_open = false;
                    this.palette_closing = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}
