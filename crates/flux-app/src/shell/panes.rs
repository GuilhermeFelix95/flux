//! Painéis de conversa, menus e janelas de confirmação.

use super::*;

impl Shell {
    pub(super) fn panes(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let store = self.store.read(cx);
        let area = div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .gap_2();

        let mut all = store.all_tabs();
        let panes: Vec<Tab> = store
            .visible()
            .into_iter()
            .filter_map(|id| all.iter().position(|t| t.id == id).map(|at| all.remove(at)))
            .collect();
        if panes.is_empty() {
            let has_projects = !store.workspaces.is_empty();
            let (name, tip, caption) = if has_projects {
                (
                    "plus",
                    tr!("Nova conversa  Ctrl+Shift+T", "New chat  Ctrl+Shift+T"),
                    tr!(
                        "Nada aberto neste workspace",
                        "Nothing open in this workspace"
                    ),
                )
            } else {
                (
                    "folder",
                    tr!("Adicionar repositório", "Add repository"),
                    tr!("Nenhum projeto aberto", "No project open"),
                )
            };
            return area.items_center().justify_center().child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(
                        icon_button("empty-action", theme, name, tip)
                            .size(px(44.))
                            .border_1()
                            .border_color(rgb(theme.line))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if has_projects {
                                    this.store.update(cx, |s, _| s.new_default_thread());
                                } else {
                                    this.add_project(cx);
                                }
                            })),
                    )
                    .child(div().text_color(rgb(theme.mut_)).child(caption)),
            );
        }
        let focused = store.focused.clone();
        let pane_count = panes.len();
        let mut panes: Vec<_> = panes
            .into_iter()
            .enumerate()
            .map(|(pane_idx, tab)| {
                let on = focused.as_ref() == Some(&tab.id);
                self.pane(tab, pane_idx, pane_count, on, cx)
            })
            .collect();
        if panes.len() <= 2 {
            area.children(panes)
        } else {
            let bottom = panes.split_off(2);
            let row_el = |children: Vec<Stateful<Div>>| {
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .gap_2()
                    .children(children)
            };
            area.flex_col().child(row_el(panes)).child(row_el(bottom))
        }
    }

    pub(super) fn pane(
        &self,
        tab: Tab,
        pane_idx: usize,
        pane_count: usize,
        on: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let id = tab.id.clone();
        let scroll_id = tab.id.clone();
        let chat_pane = tab.chat;
        let plugin_pane = tab.plugin;

        let still = self.exit_still(cx);
        let body = if chat_pane {
            let store = self.store.read(cx);
            let state = store.chats.get(&tab.id);
            let thread = store.threads.iter().find(|t| t.id == tab.id);
            match (state, thread, self.composers.get(&tab.id)) {
                (Some(state), Some(thread), Some(composer)) => {
                    // A conversa precisa do `cx` livre para registrar os cliques.
                    let (state, thread, providers, orchestrators, active_orch, model_cache, skills) = (
                        state.clone(),
                        thread.clone(),
                        store.providers.clone(),
                        store.orchestrators.clone(),
                        store.thread_orchestrators.get(&tab.id).cloned(),
                        store.model_cache.clone(),
                        store.skills.clone(),
                    );
                    let open = self.open_turn.as_ref();
                    let browsing = self.browse_provider.as_deref();
                    let browsing_orch = self.browse_orchestrator.as_deref();
                    let pending_q_owned = store.pending_questions.get(&tab.id).cloned();
                    let answered_q_owned = store
                        .answered_questions
                        .get(&tab.id)
                        .cloned()
                        .unwrap_or_default();
                    let answered_times_owned = store.answered_question_times.clone();
                    let pending_cred_owned = store
                        .pending_credentials
                        .get(&tab.id)
                        .and_then(|list| list.first())
                        .cloned();
                    let resolved_creds_owned = store
                        .resolved_credentials
                        .get(&tab.id)
                        .cloned()
                        .unwrap_or_default();
                    let pending_wt_owned = store
                        .pending_worktrees
                        .get(&tab.id)
                        .and_then(|list| list.first())
                        .cloned();
                    let ui_privileged = store.ui_privileged;
                    let daemon_connected = store.connected;
                    let queued_owned = store
                        .queued_prompts
                        .get(&tab.id)
                        .cloned()
                        .unwrap_or_default();
                    let followups_owned = store.followups.get(&tab.id).cloned().unwrap_or_default();
                    let subagents = store.subagents.get(&tab.id).cloned().unwrap_or_default();
                    let pending_q = pending_q_owned
                        .as_ref()
                        .and_then(|req| self.question_drafts.get(&tab.id).map(|d| (req, d)));
                    let pending_cred = pending_cred_owned.as_ref().and_then(|req| {
                        let ready = store.has_credential_token(&req.request_id);
                        self.credential_drafts
                            .get(&req.request_id)
                            .map(|d| (req, d, ready))
                    });
                    let pending_vault_owned = store
                        .pending_vault_approvals
                        .get(&tab.id)
                        .and_then(|list| list.first())
                        .cloned();
                    let pending_vault = pending_vault_owned
                        .as_ref()
                        .map(|req| (req, store.has_vault_token(&req.request_id)));
                    let animate_last_turn = self
                        .last_sent_turn
                        .as_ref()
                        .filter(|(id, _)| id == &tab.id)
                        .map(|(_, idx)| *idx);
                    let draft_atts: Vec<flux_protocol::ChatAttachment> = self
                        .draft_attachments
                        .get(&tab.id)
                        .cloned()
                        .unwrap_or_default();
                    // `exit_still` e `store` dividem o mesmo `cx`: calculado sem empréstimo novo.
                    let config = self
                        .leaving
                        .borrow_mut()
                        .config
                        .follow(self.open_config.clone(), still);
                    let config_opacity = config.as_ref().map_or(1., |(_, k)| *k);
                    // Só o painel em foco acompanha o card; os outros não mexem no relógio.
                    let env = on
                        .then(|| {
                            let open = self.env_card_open.then_some(());
                            self.leaving.borrow_mut().env.follow(open, still)
                        })
                        .flatten();
                    let env_opacity = env.map_or(1., |((), k)| k);
                    if config_opacity < 1. || env_opacity < 1. {
                        self.moving.set(true);
                    }
                    let env_places = env.is_some().then(|| {
                        let project = store
                            .workspaces
                            .iter()
                            .find(|w| w.id == thread.workspace_id)
                            .map(|w| w.project_id.clone());
                        let places: Vec<Workspace> = store
                            .workspaces
                            .iter()
                            .filter(|w| Some(&w.project_id) == project.as_ref())
                            .cloned()
                            .collect();
                        let here = places.iter().find(|w| w.id == thread.workspace_id);
                        // Só a conversa ainda sem mensagem escolhe onde trabalha.
                        let fresh = store
                            .chats
                            .get(&thread.id)
                            .is_some_and(|chat| chat.turns.is_empty())
                            && !store.bot_threads.iter().any(|b| b.id == thread.id);
                        let choice = crate::blocks::env_card::BranchChoice {
                            thread: thread.id.clone(),
                            fresh,
                            isolated: here.is_some_and(|w| w.is_worktree),
                            picking: self.worktree_pick.as_deref() == Some(thread.id.as_str()),
                        };
                        let branches = project
                            .as_ref()
                            .and_then(|id| store.branches.get(id))
                            .map(|list| {
                                list.iter()
                                    .filter(|(name, _)| {
                                        !here.is_some_and(|w| {
                                            w.is_worktree
                                                && w.branch.as_deref() == Some(name.as_str())
                                        })
                                    })
                                    .cloned()
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        // Lista vazia já carregada: o repositório ainda não tem commit.
                        let unborn = places.iter().any(|w| w.branch.is_some())
                            && project
                                .as_ref()
                                .and_then(|id| store.branches.get(id))
                                .is_some_and(Vec::is_empty);
                        (
                            places,
                            branches,
                            unborn,
                            store.ws_status.changes.len(),
                            choice,
                        )
                    });
                    let git_panel = store.git_panel().filter(|_| on && store.ui_privileged);
                    let show_diff_card = on
                        && (!store.ws_status.changes.is_empty()
                            || git_panel.is_some_and(|p| p.pending()));
                    let (ws_status_owned, ws_diff_rows_owned) = if show_diff_card {
                        (
                            Some(store.ws_status.clone()),
                            Some(store.ws_diff_rows.clone()),
                        )
                    } else {
                        (None, None)
                    };
                    let git_owned = git_panel.cloned();
                    let diff_card_expanded = match (ws_status_owned, ws_diff_rows_owned) {
                        // Minimizado, ele vira a pílula do cabeçalho.
                        (Some(st), Some(rows)) if !self.diff_card_minimized(cx) => {
                            let form = (self.commit_open
                                && self.commit_ws.as_deref() == Some(&thread.workspace_id))
                            .then_some(CommitForm {
                                message: &self.commit_message,
                                branch: &self.commit_branch,
                                name: &self.identity_name,
                                email: &self.identity_email,
                            });
                            let composing = form.is_some();
                            // Cópia: os botões precisam do contexto mutável.
                            let actions = git_owned.as_ref().and_then(|panel| {
                                git_actions(
                                    panel,
                                    &st,
                                    &thread,
                                    form,
                                    self.confirm_merge,
                                    theme,
                                    cx,
                                )
                            });
                            let card = diff_card_view(
                                &st,
                                &rows,
                                self.diff_card_anim,
                                self.diff_card_closing,
                                actions,
                                composing,
                                theme,
                                cx,
                            );
                            Some(card)
                        }
                        _ => None,
                    };
                    let env_picker = env_places
                        .map(|(places, branches, unborn, changes, choice)| {
                            env_card(
                                &places,
                                &branches,
                                unborn,
                                &thread.workspace_id,
                                &choice,
                                changes,
                                self.env_card_anim,
                                theme,
                                cx,
                            )
                        })
                        .map(|card| div().opacity(env_opacity).child(card).into_any_element());
                    chat(
                        &state,
                        &thread,
                        &providers,
                        &orchestrators,
                        active_orch.as_deref(),
                        &model_cache,
                        &skills,
                        composer,
                        &self.store,
                        open,
                        config.as_ref().map(|(cfg, _)| cfg),
                        config_opacity,
                        browsing,
                        browsing_orch,
                        self.config_anim,
                        &self.model_search,
                        &self.open_thoughts,
                        &self.open_activities,
                        self.drag.is_some(),
                        self.mention_idx,
                        self.mention_anim,
                        &self.mention_scroll,
                        self.mention_dismissed.as_deref(),
                        animate_last_turn,
                        pending_q,
                        &answered_q_owned,
                        &answered_times_owned,
                        pending_cred,
                        pending_vault,
                        &resolved_creds_owned,
                        pending_wt_owned.as_ref(),
                        ui_privileged,
                        daemon_connected,
                        &queued_owned,
                        &followups_owned,
                        &subagents,
                        diff_card_expanded,
                        env_picker,
                        &draft_atts,
                        &self.font_family,
                        self.font_size,
                        theme,
                        cx,
                    )
                    .into_any_element()
                }
                _ => div().flex_1().into_any_element(),
            }
        } else if plugin_pane {
            let (block, p_state, p_err) = {
                let s = self.store.read(cx);
                let blk = s.plugin_blocks.iter().find(|b| b.id == tab.id).cloned();
                let (st, er) = blk
                    .as_ref()
                    .and_then(|b| s.plugins.iter().find(|p| p.id == b.plugin_id))
                    .map(|p| (p.state, p.error.clone()))
                    .unwrap_or((flux_protocol::PluginState::Stopped, None));
                (blk, st, er)
            };
            match block {
                Some(blk) => plugin_block_view(
                    &blk,
                    p_state,
                    p_err.as_deref(),
                    &self.plugin_inputs,
                    &self.store,
                    theme,
                ),
                None => div().flex_1().into_any_element(),
            }
        } else {
            div()
                .flex_1()
                .min_h_0()
                .p_3()
                .child(terminal(self.store.clone(), tab.id.clone(), theme, on))
                .into_any_element()
        };

        let store = self.store.read(cx);
        let split = store.pane_count > 1;
        let (name, exit, cwd) = if chat_pane {
            let thread = store.threads.iter().find(|t| t.id == tab.id);
            let name = thread
                .map(|t| provider_label(&t.provider_id))
                .unwrap_or_default();
            (name, None, None)
        } else if plugin_pane {
            (tab.title.clone(), None, None)
        } else {
            let info = store.terminals.iter().find(|t| t.id == tab.id);
            (
                tab.title.clone(),
                info.and_then(|t| t.exit_code)
                    .map(|code| trf!("saiu com {code}", "exited with {code}")),
                info.map(|t| t.cwd.clone()),
            )
        };
        let place = store
            .workspaces
            .iter()
            .find(|w| Some(&w.id) == tab.workspace_id.as_ref())
            .map(|w| match &w.branch {
                Some(branch) => format!("{} / {branch}", workspace_name(store, w)),
                None => workspace_name(store, w),
            })
            .or(cwd)
            .unwrap_or_default();

        let drop_label = match &self.pane_drag {
            Some(PaneDrag::SwapPane {
                from_idx,
                active: true,
                hover_idx: Some(idx),
                ..
            }) if *idx == pane_idx && *from_idx != pane_idx => {
                Some(tr!("Trocar posição", "Swap position"))
            }
            Some(PaneDrag::TabToPane {
                active: true,
                hover_idx: Some(idx),
                ..
            }) if *idx == pane_idx => Some(tr!("Soltar aba neste painel", "Drop tab in this pane")),
            _ => None,
        };

        let close_btn = (pane_count > 1).then(|| {
            icon_button(
                SharedString::from(format!("pane-close-{pane_idx}")),
                theme,
                "x",
                tr!("Fechar painel", "Close panel"),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.store
                    .update(cx, |s, cx| s.close_pane_slot(pane_idx, cx));
                this.persist_prefs(cx);
                cx.notify();
            }))
        });

        let header: Option<AnyElement> = if let Some(plugin_header) =
            self.active_slot_view(flux_protocol::SlotKind::Header, cx)
        {
            Some(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .min_h(px(38.))
                    .w_full()
                    .min_w_0()
                    .pl(px(8.))
                    .pr(px(4.))
                    .overflow_hidden()
                    .cursor_grab()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, _| {
                            let start = (event.position.x.into(), event.position.y.into());
                            this.pane_drag = Some(PaneDrag::SwapPane {
                                from_idx: pane_idx,
                                start,
                                active: false,
                                hover_idx: None,
                            });
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(plugin_header),
                    )
                    .children(close_btn)
                    .into_any_element(),
            )
        } else if pane_count == 1 && (chat_pane || exit.is_none()) {
            None
        } else if chat_pane {
            Some(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .h(px(30.))
                    .pl(px(12.))
                    .pr(px(4.))
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .cursor_grab()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, _| {
                            let start = (event.position.x.into(), event.position.y.into());
                            this.pane_drag = Some(PaneDrag::SwapPane {
                                from_idx: pane_idx,
                                start,
                                active: false,
                                hover_idx: None,
                            });
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.))
                            .text_color(rgb(if on { theme.fg } else { theme.mut_ }))
                            .child(tab.title.clone()),
                    )
                    .children(close_btn)
                    .into_any_element(),
            )
        } else {
            Some(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .h(px(38.))
                    .pl(px(10.))
                    .pr(px(6.))
                    .min_w_0()
                    .whitespace_nowrap()
                    .cursor_grab()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, _| {
                            let start = (event.position.x.into(), event.position.y.into());
                            this.pane_drag = Some(PaneDrag::SwapPane {
                                from_idx: pane_idx,
                                start,
                                active: false,
                                hover_idx: None,
                            });
                        }),
                    )
                    .child(
                        div()
                            .max_w(px(260.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(rgb(theme.mut_))
                            .child(place),
                    )
                    .children(exit.map(|text| div().text_color(rgb(theme.mut_)).child(text)))
                    .children(close_btn)
                    .into_any_element(),
            )
        };

        div()
            .id(SharedString::from(format!("pane-{}", tab.id)))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .rounded(px(crate::theme::radius::LG))
            // A moldura só existe para separar painéis divididos.
            .when(split, |p| {
                p.border_1()
                    .border_color(rgb(if on { theme.focus } else { theme.line }))
            })
            .overflow_hidden()
            .bg(rgb(theme.pane))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                let Some(drag) = this.pane_drag.as_mut() else {
                    return;
                };
                match drag {
                    PaneDrag::SwapPane {
                        active: true,
                        hover_idx,
                        ..
                    }
                    | PaneDrag::TabToPane {
                        active: true,
                        hover_idx,
                        ..
                    } if *hover_idx != Some(pane_idx) => {
                        *hover_idx = Some(pane_idx);
                        cx.notify();
                    }
                    _ => {}
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    // Na conversa o teclado fica com o campo de mensagem.
                    if !chat_pane {
                        this.focus.focus(window, cx);
                    }
                    this.store.update(cx, |s, cx| s.select_tab(&id, cx));
                }),
            )
            .when(!chat_pane && !plugin_pane, |pane| {
                pane.on_scroll(
                    cx.listener(move |this, event, _, cx| this.on_scroll(&scroll_id, event, cx)),
                )
            })
            .children(header)
            .child(body)
            .children(drop_label.map(|label| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(crate::theme::radius::LG))
                    .border_2()
                    .border_color(rgb(theme.acc))
                    .bg(rgba((theme.acc << 8) | 0x26))
                    .child(
                        div()
                            .px_3()
                            .py(px(6.))
                            .rounded_full()
                            .bg(rgb(theme.pane))
                            .border_1()
                            .border_color(rgb(theme.acc))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.fg))
                            .child(label),
                    )
            }))
    }

    /// Menu do botão de nova aba: escolher entre Chat (ACP) ou abrir uma CLI no terminal.
    pub(super) fn new_menu(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let cli_rows: Vec<_> = store
            .providers
            .iter()
            .filter(|p| p.available)
            .map(|p| {
                let id = p.id.clone();
                let base = p.base.as_deref().unwrap_or(&p.id);
                let cmd = cli_interactive_command(base, &p.command);
                let title = p.label.clone().unwrap_or_else(|| provider_label(&id));
                let pid = id.clone();
                row(SharedString::from(format!("cli-{id}")), theme, false)
                    .child(icon(provider_icon(base), 14., theme.mut_))
                    .child(title)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.new_open = false;
                        this.new_cli_step = false;
                        this.close_settings(cx);
                        this.store.update(cx, |s, _| {
                            s.new_cli_terminal(cmd.clone(), Some(pid.clone()))
                        });
                        cx.notify();
                    }))
            })
            .collect();

        let plugin_rows: Vec<_> = store
            .plugins
            .iter()
            .filter(|p| p.state != flux_protocol::PluginState::Disabled)
            .flat_map(|p| {
                p.blocks.iter().map(|b| {
                    let pid = p.id.clone();
                    let bid = b.id.clone();
                    let title = b.title.clone();
                    let ico = if b.kind == "tui" { "term" } else { "settings" };
                    row(
                        SharedString::from(format!("new-plg-{pid}-{bid}")),
                        theme,
                        false,
                    )
                    .child(icon(ico, 14., theme.mut_))
                    .child(title)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.new_open = false;
                        this.close_settings(cx);
                        this.store
                            .update(cx, |s, _| s.open_plugin_block(&pid, &bid));
                        cx.notify();
                    }))
                })
            })
            .collect();
        let has_plugins = !plugin_rows.is_empty();
        let browser_live = store.browser_live();

        let body = if !self.new_cli_step {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    row("new-chat", theme, false)
                        .child(icon("agent", 14., theme.acc))
                        .child("Chat")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.new_open = false;
                            this.close_settings(cx);
                            this.store.update(cx, |s, _| s.new_default_thread());
                            cx.notify();
                        })),
                )
                .child(
                    row("new-cli-step", theme, false)
                        .child(icon("term", 14., theme.mut_))
                        .child(div().flex_1().child("CLI"))
                        .child(div().text_color(rgb(theme.mut_)).child("›"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.new_cli_step = true;
                            cx.notify();
                        })),
                )
                .when(browser_live, |menu| {
                    menu.child(
                        row("new-browser", theme, false)
                            .child(icon("globe", 14., theme.mut_))
                            .child(tr!("Navegador", "Browser"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_open = false;
                                this.close_settings(cx);
                                let place = this.review_place.dock_place();
                                this.store.update(cx, |s, _| {
                                    s.dock_active.remove(&place);
                                });
                                this.set_right_panel_mode(RightPanelMode::Browser, window, cx);
                                this.sync_panel_project(cx);
                                if !this.review_open || this.review_closing {
                                    this.open_review(cx);
                                }
                                this.review_opening = false;
                                this.review_animate = false;
                                cx.notify();
                            })),
                    )
                })
                .when(has_plugins, |menu| {
                    menu.child(
                        div()
                            .mt_1()
                            .pt_1()
                            .border_t_1()
                            .border_color(rgb(theme.line))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(plugin_rows),
                    )
                })
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    row("new-cli-back", theme, false)
                        .child(div().text_color(rgb(theme.mut_)).child("‹"))
                        .child(
                            div()
                                .text_color(rgb(theme.mut_))
                                .child(tr!("Voltar", "Back")),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.new_cli_step = false;
                            cx.notify();
                        })),
                )
                .children(cli_rows)
                .child(
                    div()
                        .mt_1()
                        .pt_1()
                        .border_t_1()
                        .border_color(rgb(theme.line))
                        .child(
                            row("new-cli-shell", theme, false)
                                .child(icon("term", 14., theme.mut_))
                                .child("Shell")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.new_open = false;
                                    this.new_cli_step = false;
                                    this.close_settings(cx);
                                    this.store.update(cx, |s, _| s.new_terminal());
                                    cx.notify();
                                })),
                        ),
                )
        };

        let win_w: f32 = window.viewport_size().width.into();
        let fallback_x = if self.collapsed { 56. } else { 220. };
        let anchor_x = self.new_anchor_x.unwrap_or(fallback_x);
        // Perto da borda o menu se prende à direita: `viewport_size` inclui a sombra
        // da moldura, e uma conta pela largura deixaria o menu passar da janela.
        let menu_left = (anchor_x - 20.).max(12.);
        let fits = menu_left + 220. + 48. <= win_w;

        div()
            .id("new-menu")
            .occlude()
            .absolute()
            .map(|m| {
                if fits {
                    m.left(px(menu_left))
                } else {
                    m.right(px(12.))
                }
            })
            .when(self.tabbar_edge == TabbarEdge::Top, |m| m.top(px(46.)))
            .when(self.tabbar_edge == TabbarEdge::Bottom, |m| {
                m.bottom(px(52.))
            })
            .w(px(220.))
            .p(px(6.))
            .rounded(px(crate::theme::radius::LG))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.close_new_menu(cx);
            }))
            .child(body)
            .with_animation(
                SharedString::from(if self.new_closing {
                    format!("new-pop-close-{}", self.new_anim)
                } else {
                    format!("new-pop-open-{}", self.new_anim)
                }),
                motion::anim(motion::POPOVER_MS),
                {
                    let closing = self.new_closing;
                    move |el, delta| {
                        if closing {
                            el.mt(px(8.0 * delta)).opacity(1.0 - delta)
                        } else {
                            el.mt(px(8.0 * (1.0 - delta))).opacity(delta)
                        }
                    }
                },
            )
    }

    pub(super) fn ask_remove_project(&mut self, project_id: String, cx: &mut Context<Self>) {
        self.confirm_anim += 1;
        self.confirm = Some(if self.store.read(cx).project_has_drafts(&project_id) {
            ConfirmModal {
                title: tr!("Há arquivos não salvos", "There are unsaved files"),
                detail: tr!(
                    "Salve ou descarte os rascunhos deste projeto antes de removê-lo.",
                    "Save or discard this project's drafts before removing it."
                ),
                confirm_label: tr!("Entendi", "Got it"),
                destructive: false,
                action: ConfirmAction::Dismiss,
            }
        } else {
            // A contagem de credenciais do modal depende da lista do cofre.
            self.store.update(cx, |s, _| s.refresh_vault());
            ConfirmModal {
                title: tr!("Remover projeto do Flux?", "Remove project from Flux?"),
                detail: "",
                confirm_label: tr!("Remover do Flux", "Remove from Flux"),
                destructive: true,
                action: ConfirmAction::RemoveProject(project_id),
            }
        });
        cx.notify();
    }

    /// Avisos da remoção de projeto, recalculados a cada quadro a partir do estado atual.
    pub(super) fn remove_project_body(&self, project_id: &str, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let store = self.store.read(cx);
        let ids: Vec<&str> = store
            .workspaces
            .iter()
            .filter(|w| w.project_id == project_id)
            .map(|w| w.id.as_str())
            .collect();
        let agents = store
            .threads
            .iter()
            .filter(|t| ids.contains(&t.workspace_id.as_str()))
            .filter(|t| {
                matches!(
                    t.state,
                    AgentState::Working | AgentState::WaitingApproval | AgentState::WaitingInput
                )
            })
            .count();
        let terminals = store
            .terminals
            .iter()
            .filter(|t| t.exit_code.is_none())
            .filter(|t| {
                t.workspace_id
                    .as_deref()
                    .is_some_and(|id| ids.contains(&id))
            })
            .count();
        let credentials = project_credentials(store, project_id);
        let worktrees: Vec<String> = store
            .workspaces
            .iter()
            .filter(|w| w.project_id == project_id && w.is_worktree)
            .map(|w| w.path.clone())
            .collect();
        let line = |color: u32, text: String| div().text_color(rgb(color)).child(text);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(px(13.))
            .line_height(px(19.))
            .child(line(
                theme.mut_,
                tr!(
                    "Conversas, histórico e memórias deste projeto serão apagados. Não há como desfazer.",
                    "Chats, history and memories of this project will be deleted. This cannot be undone."
                )
                .into(),
            ))
            .when(agents + terminals > 0, |d| {
                d.child(line(
                    theme.warn,
                    trf!(
                        "Em execução e serão encerrados: {agents} agente(s) e {terminals} terminal(is).",
                        "Running and will be stopped: {agents} agent(s) and {terminals} terminal(s)."
                    ),
                ))
            })
            .when(credentials > 0, |d| {
                d.child(line(
                    theme.bad,
                    trf!(
                        "{credentials} credencial(is) do Cofre serão apagadas, inclusive do chaveiro do sistema.",
                        "{credentials} vault credential(s) will be deleted, including from the system keychain."
                    ),
                ))
            })
            .when(!worktrees.is_empty(), |d| {
                d.child(line(
                    theme.mut_,
                    trf!(
                        "{} worktree(s) continuam no disco, com suas branches, mas saem do Flux:",
                        "{} worktree(s) remain on disk, with their branches, but leave Flux:",
                        worktrees.len()
                    ),
                ))
                .child(
                    div()
                        .id("remove-project-worktrees")
                        .flex()
                        .flex_col()
                        .max_h(px(92.))
                        .overflow_y_scroll()
                        .px(px(10.))
                        .py_2()
                        .rounded(px(crate::theme::radius::MD))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .font_family(MONO_FONT)
                        .text_size(px(11.5))
                        .text_color(rgb(theme.mut_))
                        .children(worktrees),
                )
            })
            .child(line(
                theme.fg,
                tr!(
                    "Nenhum arquivo do projeto é apagado do computador.",
                    "No project files are deleted from your computer."
                )
                .into(),
            ))
    }

    /// Modal próprio de confirmação (AMOLED / Branco Gelo, animado).
    pub(super) fn confirm_modal(
        &self,
        modal: &ConfirmModal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let action = modal.action.clone();
        let accent = if modal.destructive {
            theme.bad
        } else {
            theme.acc
        };
        let anim_id = SharedString::from(format!("confirm-modal-{}", self.confirm_anim));
        let project = match &modal.action {
            ConfirmAction::RemoveProject(id) => Some(id.clone()),
            _ => None,
        };
        let title = project
            .as_ref()
            .and_then(|id| {
                let store = self.store.read(cx);
                store.projects.iter().find(|p| &p.id == id)
            })
            .map_or_else(
                || modal.title.to_owned(),
                |p| trf!("Remover “{}” do Flux?", "Remove “{}” from Flux?", p.name),
            );
        let body = project.as_ref().map(|id| self.remove_project_body(id, cx));
        let dismiss = matches!(modal.action, ConfirmAction::Dismiss);

        backdrop("confirm-backdrop")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.confirm = None;
                    cx.notify();
                }),
            )
            .child(
                dialog(
                    "confirm-card",
                    theme,
                    if body.is_some() { 440. } else { 396. },
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .map(|d| match body {
                            Some(body) => d.child(body),
                            None => d.child(
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(19.))
                                    .text_color(rgb(theme.mut_))
                                    .child(modal.detail),
                            ),
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .pt_1()
                        .when(!dismiss, |d| {
                            d.child(
                                button(
                                    "confirm-cancel",
                                    theme,
                                    ButtonKind::Secondary,
                                    tr!("Cancelar", "Cancel"),
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.confirm = None;
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .child(
                            button(
                                "confirm-ok",
                                theme,
                                if accent == theme.bad {
                                    ButtonKind::Danger
                                } else {
                                    ButtonKind::Primary
                                },
                                modal.confirm_label,
                            )
                            .debug_selector(|| "confirm-ok".into())
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.execute_confirm(action.clone(), cx);
                                },
                            )),
                        ),
                )
                .with_animation(
                    anim_id,
                    motion::anim(motion::OVERLAY_MS),
                    |el, delta| el.opacity(delta).mt(px(14. * (1. - delta))),
                ),
            )
    }

    pub(super) fn worktree_modal_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let anim_id = SharedString::from(format!("wt-modal-{}", self.worktree_anim));
        backdrop("wt-backdrop")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.worktree_modal = None;
                    cx.notify();
                }),
            )
            .child(
                dialog("wt-card", theme, 400.)
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon("branch", 15., theme.acc))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(tr!("Nova Worktree Git", "New Git Worktree")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme.mut_))
                            .child(
                                tr!(
                                    "Cria uma cópia isolada em nova branch (flux/<nome>) para trabalhar em paralelo sem tocar na branch atual.",
                                    "Creates an isolated copy on a new branch (flux/<name>) to work in parallel without touching the current branch."
                                ),
                            ),
                    )
                    .child(
                        div()
                            .px_2()
                            .py(px(4.))
                            .rounded(px(crate::theme::radius::MD))
                            .bg(rgb(theme.hover))
                            .border_1()
                            .border_color(rgb(theme.line))
                            .child(gpui_kit::component::input::Input::new(&self.worktree_input).appearance(false)),
                    )
                    .child(
                        div()
                            .px_2()
                            .py(px(4.))
                            .rounded(px(crate::theme::radius::MD))
                            .bg(rgb(theme.hover))
                            .border_1()
                            .border_color(rgb(theme.line))
                            .child(
                                gpui_kit::component::input::Input::new(&self.worktree_setup_input)
                                    .appearance(false),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                button(
                                    "wt-cancel",
                                    theme,
                                    ButtonKind::Secondary,
                                    tr!("Cancelar", "Cancel"),
                                )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.worktree_modal = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button(
                                    "wt-create",
                                    theme,
                                    ButtonKind::Primary,
                                    tr!("Criar worktree", "Create worktree"),
                                )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_worktree(window, cx);
                                    })),
                            ),
                    )
                    .with_animation(
                        anim_id,
                        motion::anim(motion::OVERLAY_MS),
                        |el, delta| el.opacity(delta).mt(px(12. * (1. - delta))),
                    ),
            )
    }

    /// Modal centralizado de uso e quotas reais (5h, semanal e limites reportados pelas CLIs).
    pub(super) fn usage_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let store = self.store.read(cx);
        let loading = store.usage_loading;
        let focused_provider_id = store.focused.as_deref().and_then(|fid| {
            store
                .threads
                .iter()
                .find(|t| t.id == fid)
                .map(|t| t.provider_id.as_str())
        });
        let rows: Vec<_> = store
            .usage
            .iter()
            .map(|u| {
                let ico = provider_icon(u.base.as_deref().unwrap_or(&u.provider_id));
                let title = u
                    .label
                    .clone()
                    .unwrap_or_else(|| provider_label(&u.provider_id));
                let turns_txt = if u.turns == 1 {
                    tr!("1 turno no Flux", "1 turn in Flux").to_owned()
                } else {
                    trf!("{} turnos no Flux", "{} turns in Flux", u.turns)
                };
                let in_use = is_active_usage_provider(&u.provider_id, focused_provider_id);
                let in_use_badge = in_use.then(|| {
                    div()
                        .px(px(7.))
                        .py(px(1.))
                        .rounded(px(crate::theme::radius::SM))
                        .bg(rgb(theme.raise))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.fg))
                        .child(tr!("Em uso", "In use"))
                });
                let plan_badge = u.plan.as_ref().map(|plan| {
                    div()
                        .px(px(7.))
                        .py(px(1.))
                        .rounded(px(crate::theme::radius::SM))
                        .bg(rgb(theme.raise))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.acc))
                        .child(plan.clone())
                });
                let has_quota = has_quota_windows(&u.windows);
                let display_windows: Vec<_> = u
                    .windows
                    .iter()
                    .filter(|w| {
                        has_quota
                            || w.used_percent.is_some()
                            || !(w.label == "Quota"
                                && (w.detail.contains("Indisponível")
                                    || w.detail.contains("Unavailable")))
                    })
                    .collect();
                let has_windows = !display_windows.is_empty();
                let win_rows: Vec<_> = display_windows
                    .into_iter()
                    .map(|w| {
                        let bar = w.used_percent.map(|used| {
                            let is_context = w.label == "Contexto ativo"
                                || w.label == tr!("Contexto ativo", "Active context");
                            let remaining = (100. - used).clamp(0., 100.);
                            let fill = if is_context { used } else { remaining };
                            let color = if is_context {
                                if used >= 85. { theme.warn } else { theme.acc }
                            } else if remaining <= 5. {
                                theme.bad
                            } else if remaining <= 20. {
                                theme.warn
                            } else {
                                theme.acc
                            };
                            div()
                                .w_full()
                                .h(px(5.))
                                .rounded_full()
                                .bg(rgb(theme.line))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative((fill / 100.).clamp(0., 1.)))
                                        .rounded_full()
                                        .bg(rgb(color)),
                                )
                        });
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .text_size(px(12.))
                                    .child(div().text_color(rgb(theme.mut_)).child(
                                        if w.label == "Contexto ativo" {
                                            tr!("Contexto ativo", "Active context").to_owned()
                                        } else {
                                            w.label.clone()
                                        },
                                    ))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme.fg))
                                            .child(if w.detail == "Indisponível no momento" {
                                                tr!(
                                                    "Indisponível no momento",
                                                    "Unavailable at the moment"
                                                )
                                                .to_owned()
                                            } else {
                                                w.detail.clone()
                                            }),
                                    ),
                            )
                            .children(bar)
                    })
                    .collect();

                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(14.))
                    .rounded(px(crate::theme::radius::LG))
                    .bg(rgb(theme.hover))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon(ico, 15., theme.acc))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.))
                                    .child(title),
                            )
                            .children(in_use_badge)
                            .children(plan_badge)
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme.mut_))
                                    .child(turns_txt),
                            ),
                    )
                    .when(!has_quota, |card| {
                        card.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme.mut_))
                                .child(tr!("Limite indisponível", "Limit unavailable")),
                        )
                    })
                    .when(has_windows, |card| {
                        card.child(div().flex().flex_col().gap(px(9.)).children(win_rows))
                    })
            })
            .collect();
        let empty = rows.is_empty();

        let closing = self.usage_closing;
        let duration = if closing {
            motion::CLOSE_MS
        } else {
            motion::DURATION_MS
        };
        div()
            .id("usage-backdrop")
            // Fechando, os cliques já chegam ao que está embaixo.
            .when(!closing, |d| d.occlude())
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(if theme.dark { 0x000000b3 } else { 0x0c111d66 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_usage(cx);
                }),
            )
            .child(
                div()
                    .id("usage-card")
                    .flex()
                    .flex_col()
                    .w(px(560.))
                    .max_h(px(580.))
                    .rounded(px(crate::theme::radius::XL))
                    .bg(rgb(theme.pane))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .px(px(18.))
                            .py(px(14.))
                            .border_b_1()
                            .border_color(rgb(theme.line))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(tr!("Uso e Quotas", "Usage and Quotas")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(rgb(theme.mut_))
                                            .child(tr!(
                                                "Limites reais restantes (5h e semanal) por CLI",
                                                "Actual remaining limits (5h and weekly) per CLI"
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .id("usage-refresh")
                                            .px(px(10.))
                                            .py(px(5.))
                                            .rounded(px(crate::theme::radius::MD))
                                            .bg(rgb(theme.hover))
                                            .border_1()
                                            .border_color(rgb(theme.line))
                                            .text_size(px(11.5))
                                            .text_color(rgb(theme.fg))
                                            .cursor_pointer()
                                            .hover(|b| b.bg(rgb(theme.raise)))
                                            .active(|b| b.opacity(0.75))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.store
                                                    .update(cx, |s, cx| s.refresh_usage(true, cx));
                                            }))
                                            .child(if loading {
                                                tr!("Atualizando…", "Refreshing…")
                                            } else {
                                                tr!("Atualizar", "Refresh")
                                            }),
                                    )
                                    .child(
                                        icon_button(
                                            "usage-close",
                                            theme,
                                            "x",
                                            tr!("Fechar", "Close"),
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.close_usage(cx);
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("usage-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p(px(16.))
                            .child(div().flex().flex_col().gap(px(10.)).children(rows))
                            .when(empty, |box_| {
                                box_.child(
                                    div()
                                        .py_6()
                                        .text_center()
                                        .text_size(px(12.5))
                                        .text_color(rgb(theme.mut_))
                                        .child(tr!(
                                            "Consultando quotas reais das CLIs…",
                                            "Checking actual CLI quotas…"
                                        )),
                                )
                            }),
                    )
                    .with_animation(
                        SharedString::from(if self.usage_closing {
                            format!("usage-card-close-{}", self.usage_anim)
                        } else {
                            format!("usage-card-open-{}", self.usage_anim)
                        }),
                        motion::anim(duration),
                        move |el, delta| {
                            if closing {
                                el.mt(px(10.0 * delta))
                            } else {
                                el.opacity(delta).mt(px(10.0 * (1.0 - delta)))
                            }
                        },
                    ),
            )
            // O fundo escuro some junto com o card, não depois dele.
            .with_animation(
                SharedString::from(format!("usage-backdrop-{closing}-{}", self.usage_anim)),
                motion::anim(duration),
                move |el, delta| el.opacity(if closing { 1.0 - delta } else { 1.0 }),
            )
    }
}
