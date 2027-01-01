//! Plugins e orquestradores.

use super::*;

impl Store {
    pub fn open_plugin_block(&mut self, plugin_id: &str, block_id: &str) {
        let blk_key = dock::key(plugin_id, block_id);
        if !self.open_blocks.contains(&blk_key) {
            self.open_blocks.push(blk_key);
            self.mark_prefs_dirty();
        }
        // Um painel por bloco: se já está aberto, só vem para a frente.
        let place = self.place_for(plugin_id, block_id);
        if place != dock::Place::Tab
            && let Some(open) = self
                .plugin_blocks
                .iter()
                .find(|b| b.plugin_id == plugin_id && b.block_id == block_id)
        {
            self.dock_active.insert(place, open.id.clone());
            return;
        }
        self.call(
            Request::PluginBlockOpened,
            "plugin.block_open",
            json!({
                "plugin_id": plugin_id,
                "block_id": block_id,
                "workspace_id": self.focused_workspace(),
            }),
        );
    }

    pub fn plugin_block_action(
        &mut self,
        block_instance_id: &str,
        action_id: &str,
        payload: Value,
    ) {
        if let Some(rest) = block_instance_id.strip_prefix("slot:")
            && let Some((plugin_id, slot)) = rest.split_once(':')
        {
            self.call(
                Request::Other,
                "plugin.slot_action",
                json!({
                    "plugin_id": plugin_id,
                    "slot": slot,
                    "action_id": action_id,
                    "payload": payload,
                }),
            );
            return;
        }
        self.call(
            Request::Other,
            "plugin.block_action",
            json!({
                "block_instance_id": block_instance_id,
                "action_id": action_id,
                "payload": payload,
            }),
        );
    }

    /// Envia snapshot ao vivo do Flux para plugins que ocupam slots ativos (com dedup).
    pub fn sync_slot_state(
        &mut self,
        active_slots: &BTreeMap<String, String>,
        review_open: bool,
        sidebar_collapsed: bool,
        sidebar_side: &str,
        tabbar_edge: &str,
    ) {
        if !self.connected || active_slots.is_empty() {
            return;
        }
        let valid_active: BTreeMap<&String, &String> = active_slots
            .iter()
            .filter(|(_, key)| {
                let Some((pid, sid)) = key.split_once('/') else {
                    return false;
                };
                self.plugins.iter().any(|p| {
                    p.id == pid
                        && p.state != PluginState::Disabled
                        && p.slots.iter().any(|s| s.id == sid)
                })
            })
            .collect();
        if valid_active.is_empty() {
            return;
        }
        let focused_ws = self.focused_workspace();
        let workspaces: Vec<Value> = self
            .workspaces
            .iter()
            .map(|w| {
                let name = self
                    .projects
                    .iter()
                    .find(|p| p.id == w.project_id && !w.is_worktree)
                    .map(|p| p.name.as_str())
                    .unwrap_or(&w.name);
                json!({
                    "id": w.id,
                    "project_id": w.project_id,
                    "name": name,
                    "branch": w.branch,
                    "is_worktree": w.is_worktree,
                    "active": focused_ws.as_deref() == Some(&w.id),
                })
            })
            .collect();
        let tabs: Vec<Value> = self
            .all_tabs()
            .into_iter()
            .map(|t| {
                let kind = if t.plugin {
                    "plugin"
                } else if t.chat {
                    "chat"
                } else {
                    "terminal"
                };
                json!({
                    "id": t.id,
                    "title": t.title,
                    "kind": kind,
                    "workspace_id": t.workspace_id,
                    "active": self.focused.as_deref() == Some(&t.id),
                    "busy": matches!(t.state, AgentState::Working | AgentState::WaitingApproval),
                })
            })
            .collect();
        let payload = json!({
            "active": valid_active,
            "state": {
                "workspaces": workspaces,
                "tabs": tabs,
                "focused_tab": self.focused,
                "pane_count": self.pane_count,
                "review_open": review_open,
                "sidebar_collapsed": sidebar_collapsed,
                "sidebar_side": sidebar_side,
                "tabbar_edge": tabbar_edge,
                "daemon_connected": self.connected,
            }
        });
        if self.last_slot_state_sent.as_ref() == Some(&payload) {
            return;
        }
        self.last_slot_state_sent = Some(payload.clone());
        self.call(Request::Other, "plugin.slot_state", payload);
    }

    /// Kill-switch (`Ctrl+Alt+Shift+R`): desativa apenas plugins de slot e limpa as árvores.
    pub fn disable_slot_plugins(&mut self, cx: &mut Context<Self>) {
        self.slot_roots.clear();
        self.last_slot_state_sent = None;
        self.call(Request::Other, "plugin.disable_slots", json!({}));
        self.call(Request::Plugins, "plugin.list", json!({}));
        cx.notify();
    }

    pub fn close_plugin_block(&mut self, block_instance_id: &str, cx: &mut Context<Self>) {
        if let Some(inst) = self
            .plugin_blocks
            .iter()
            .find(|b| b.id == block_instance_id)
        {
            let blk_key = dock::key(&inst.plugin_id, &inst.block_id);
            self.open_blocks.retain(|k| k != &blk_key);
            self.mark_prefs_dirty();
        }
        self.plugin_blocks.retain(|b| b.id != block_instance_id);
        self.sync_visible();
        self.call(
            Request::Other,
            "plugin.block_close",
            json!({"block_instance_id": block_instance_id}),
        );
        cx.notify();
    }

    pub fn plugin_command_exec(&mut self, plugin_id: &str, command_id: &str) {
        self.call(
            Request::Other,
            "plugin.command_exec",
            json!({
                "plugin_id": plugin_id,
                "command_id": command_id,
                "workspace_id": self.focused_workspace(),
            }),
        );
    }

    pub(super) fn push_plugin_notification(&mut self, notif: PluginNotification) {
        let id = notif.id.clone();
        self.plugin_toasts.push((notif, Instant::now()));
        if self.plugin_toasts.len() > 3 {
            let overflow = self.plugin_toasts.len() - 3;
            self.plugin_toasts.drain(0..overflow);
        }
        self.pending_toast_timers.push(id);
    }

    pub fn dismiss_toast(&mut self, id: &str, cx: &mut Context<Self>) {
        let before = self.plugin_toasts.len();
        self.plugin_toasts.retain(|(n, _)| n.id != id);
        if self.plugin_toasts.len() != before {
            cx.notify();
        }
    }

    /// Atalhos de plugins habilitados sem conflito declarado pelo daemon.
    pub fn active_plugin_keybindings(&self) -> Vec<(String, PluginKeybindingSpec)> {
        active_keybindings_from(&self.plugins)
    }

    pub(super) fn notify_focus_changed(&mut self) {
        if !self.connected {
            return;
        }
        let has_listener = self.plugins.iter().any(|p| {
            p.state != PluginState::Disabled && p.events.iter().any(|e| e == "focus.changed")
        });
        if !has_listener {
            return;
        }
        let next = (self.focused_workspace(), self.focused.clone());
        if self.last_focus_sent.as_ref() == Some(&next) {
            return;
        }
        self.last_focus_sent = Some(next.clone());
        self.call(
            Request::Other,
            "plugin.focus_changed",
            json!({
                "workspace_id": next.0,
                "tab_id": next.1,
            }),
        );
    }

    pub fn plugin_enable(&mut self, plugin_id: &str) {
        self.call(
            Request::Other,
            "plugin.enable",
            json!({"plugin_id": plugin_id}),
        );
        self.call(Request::Plugins, "plugin.list", json!({}));
    }

    pub fn plugin_disable(&mut self, plugin_id: &str) {
        self.call(
            Request::Other,
            "plugin.disable",
            json!({"plugin_id": plugin_id}),
        );
        self.call(Request::Plugins, "plugin.list", json!({}));
        self.call(Request::PluginBlocks, "plugin.blocks", json!({}));
    }

    pub fn plugin_restart(&mut self, plugin_id: &str) {
        self.call(
            Request::Other,
            "plugin.restart",
            json!({"plugin_id": plugin_id}),
        );
        self.call(Request::Plugins, "plugin.list", json!({}));
    }

    pub fn official_call(&mut self, method: &str, params: Value) {
        self.call(Request::Official, method, params);
    }

    pub fn plugin_reload(&mut self) {
        self.call(Request::Plugins, "plugin.reload", json!({}));
    }

    pub fn github_install(&mut self, url: &str) {
        if self.github_busy {
            return;
        }
        self.github_busy = true;
        self.github_error = None;
        self.github_installed = None;
        self.call(
            Request::GithubInstall,
            "plugin.github_install",
            json!({"url": url}),
        );
    }

    pub fn github_check(&mut self) {
        if self.github_busy || !self.ui_privileged || self.github_installed.is_some() {
            return;
        }
        self.github_busy = true;
        self.github_error = None;
        self.call(Request::GithubCheck, "plugin.github_check", json!({}));
    }

    pub fn github_update(&mut self, id: &str) {
        if self.github_busy {
            return;
        }
        self.github_busy = true;
        self.github_error = None;
        self.call(
            Request::GithubUpdate,
            "plugin.github_update",
            json!({"plugin_id": id}),
        );
    }

    /// Aplica a versão pendente (`rollback: false`) ou volta à anterior.
    pub fn swap_plugin_version(&mut self, id: &str, rollback: bool) {
        if self.github_busy {
            return;
        }
        self.github_busy = true;
        self.github_error = None;
        let method = if rollback {
            "plugin.rollback"
        } else {
            "plugin.apply_update"
        };
        self.call(Request::PluginSwap, method, json!({"plugin_id": id}));
    }

    /// Há versão nova esperando o usuário, local ou do GitHub.
    pub fn plugin_update_pending(&self) -> bool {
        self.plugins.iter().any(|p| p.pending_version.is_some())
            || self
                .github_updates
                .iter()
                .any(|info| info["available"] == true && info["modified"] != true)
    }

    pub fn github_activate(&mut self, id: &str) {
        if self.github_busy {
            return;
        }
        self.github_busy = true;
        self.github_error = None;
        self.call(
            Request::GithubEnable,
            "plugin.enable",
            json!({"plugin_id": id}),
        );
    }

    pub fn delete_plugin(&mut self, plugin_id: &str) {
        self.call(
            Request::Plugins,
            "plugin.delete",
            json!({"plugin_id": plugin_id}),
        );
        self.call(Request::PluginBlocks, "plugin.blocks", json!({}));
    }

    pub(super) fn apply_orchestrators(&mut self, list: Vec<OrchestratorSpec>) {
        let selected = self.thread_orchestrators.len();
        self.thread_orchestrators
            .retain(|_, oid| list.iter().any(|o| o.id == *oid && o.error.is_none()));
        if self.thread_orchestrators.len() != selected {
            self.mark_prefs_dirty();
        }
        if self
            .preferred_orchestrator
            .as_deref()
            .is_some_and(|oid| !list.iter().any(|o| o.id == oid && o.error.is_none()))
        {
            self.preferred_orchestrator = None;
            self.mark_prefs_dirty();
        }
        self.orchestrators = list;
    }

    /// Relê a lista sem notificar os outros clientes.
    pub fn refresh_orchestrators(&mut self) {
        self.call(Request::Orchestrators, "orchestrator.list", json!({}));
    }

    pub fn reload_orchestrators(&mut self) {
        self.call(Request::Orchestrators, "orchestrator.reload", json!({}));
    }

    pub fn delete_orchestrator(&mut self, id: &str) {
        self.thread_orchestrators.retain(|_, oid| oid != id);
        if self.preferred_orchestrator.as_deref() == Some(id) {
            self.preferred_orchestrator = None;
        }
        self.mark_prefs_dirty();
        self.call(
            Request::Orchestrators,
            "orchestrator.delete",
            json!({"id": id}),
        );
    }

    pub fn select_orchestrator(
        &mut self,
        thread_id: &str,
        orchestrator_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.select_orchestrator_no_cx(thread_id, orchestrator_id);
        cx.notify();
    }

    pub(super) fn select_orchestrator_no_cx(&mut self, thread_id: &str, orchestrator_id: &str) {
        let Some(spec) = self
            .orchestrators
            .iter()
            .find(|o| o.id == orchestrator_id && o.error.is_none())
            .cloned()
        else {
            return;
        };
        self.thread_orchestrators
            .insert(thread_id.to_owned(), spec.id.clone());
        self.preferred_orchestrator = Some(spec.id);
        self.mark_prefs_dirty();

        let planner = &spec.planner;
        let same_provider = self
            .threads
            .iter()
            .any(|t| t.id == thread_id && t.provider_id == planner.provider);
        let initial_model = planner.model.as_deref().map(|m| ("model", m));
        if !same_provider {
            if let Some(thread) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                thread.provider_id = planner.provider.clone();
            }
            self.switching_provider
                .insert(thread_id.to_owned(), planner.provider.clone());
            let mut cached = self
                .model_cache
                .get(&planner.provider)
                .cloned()
                .unwrap_or_default();
            if let Some((cid, val)) = initial_model
                && let Some(opt) = cached.iter_mut().find(|o| o.id == cid)
            {
                opt.current = val.to_owned();
            }
            if let Some(chat) = self.chats.get_mut(thread_id) {
                chat.config_options = cached;
            }
            let mut params = json!({"thread_id": thread_id, "provider_id": planner.provider});
            if let Some((cid, val)) = initial_model {
                params["config_id"] = json!(cid);
                params["value"] = json!(val);
            }
            self.call(
                Request::SetProvider(thread_id.to_owned()),
                "acp.set_provider",
                params,
            );
        } else if let Some(model) = planner.model.as_deref() {
            let model_opt_id = self
                .chats
                .get(thread_id)
                .and_then(|c| c.config_options.iter().find(|o| o.category == "model"))
                .map(|o| o.id.clone())
                .unwrap_or_else(|| "model".into());
            if let Some(chat) = self.chats.get_mut(thread_id)
                && let Some(opt) = chat
                    .config_options
                    .iter_mut()
                    .find(|o| o.id == model_opt_id)
            {
                opt.current = model.to_owned();
            }
            self.call(
                Request::Other,
                "acp.set_config",
                json!({"thread_id": thread_id, "config_id": model_opt_id, "value": model}),
            );
        }
        if let Some(effort) = planner.effort.as_deref() {
            let effort_opt_id = self
                .chats
                .get(thread_id)
                .and_then(|c| {
                    c.config_options
                        .iter()
                        .find(|o| o.category == "thought_level" || o.category == "effort")
                })
                .map(|o| o.id.clone())
                .or_else(|| {
                    self.model_cache.get(&planner.provider).and_then(|opts| {
                        opts.iter()
                            .find(|o| o.category == "thought_level" || o.category == "effort")
                            .map(|o| o.id.clone())
                    })
                })
                .unwrap_or_else(|| "thought_level".into());
            if let Some(chat) = self.chats.get_mut(thread_id)
                && let Some(opt) = chat
                    .config_options
                    .iter_mut()
                    .find(|o| o.id == effort_opt_id)
            {
                opt.current = effort.to_owned();
            }
            self.call(
                Request::Other,
                "acp.set_config",
                json!({"thread_id": thread_id, "config_id": effort_opt_id, "value": effort}),
            );
        }
    }

    pub fn clear_orchestrator(&mut self, thread_id: &str) {
        if self.thread_orchestrators.remove(thread_id).is_some() {
            self.preferred_orchestrator = None;
            self.mark_prefs_dirty();
        }
    }
}
