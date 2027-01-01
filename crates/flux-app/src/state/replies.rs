//! Respostas do daemon aos pedidos do app.

use super::*;

impl Store {
    pub(crate) fn on_message(&mut self, mut message: Value) -> bool {
        if message["method"] == "terminal.grid" {
            if let Ok(frame) = serde_json::from_value::<Frame>(message["params"].take())
                && let Some(screen) = self.screens.get_mut(&frame.id)
            {
                screen.apply(frame);
                return true;
            }
            return false;
        }
        if message["method"] == "browser.url" && (self.browser.open || self.browser.watching) {
            if let Some(url) = message["params"]["url"].as_str() {
                self.browser.url = url.to_owned();
                return true;
            }
            return false;
        }
        if message["method"] == "browser.closed" {
            self.browser.show(None);
            self.browser.loading = false;
            self.browser.action = None;
            return self.browser.open;
        }
        if message["method"] == "browser.navigated" {
            // Login recusado não apaga a página aberta.
            if message["params"]["action"] == "login" {
                self.browser.login_error = message["params"]["error"].as_str().map(str::to_owned);
                return self.browser.open;
            }
            let failed = !message["params"]["error"].is_null();
            self.browser.failed = failed;
            if failed {
                self.browser.loading = false;
                self.browser.show(None);
            }
            return self.browser.open;
        }
        if message["method"] == "acp.event" {
            self.on_agent_event(message["params"].take());
            return true;
        }
        if message["method"] == "orchestrator.event" {
            let params = message["params"].take();
            if params["kind"] == "reloaded"
                && let Ok(list) =
                    serde_json::from_value::<Vec<OrchestratorSpec>>(params["orchestrators"].clone())
            {
                self.apply_orchestrators(list);
                return true;
            }
            self.call(Request::Orchestrators, "orchestrator.list", json!({}));
            return true;
        }
        if message["method"] == "memory.event" {
            self.call(Request::Memories, "memory.list", json!({}));
            return true;
        }
        if message["method"] == "vault.event" {
            if self.ui_privileged {
                let kind = message["params"]["kind"].as_str().unwrap_or_default();
                if matches!(kind, "approval_opened" | "approval_resolved") {
                    self.call(
                        Request::VaultPendingApprovals,
                        "vault.pending_approvals",
                        json!({}),
                    );
                }
                self.call(Request::VaultList, "vault.list", json!({}));
            }
            return true;
        }
        if message["method"] == "attention.changed" {
            return self.set_attention(message["params"].take());
        }
        if message["method"] == "plugin.event" {
            let params = message["params"].take();
            let kind = params["kind"].as_str().unwrap_or_default();
            if kind == "official" {
                self.call(Request::Official, "official.list", json!({}));
                return false;
            }
            if kind == "tools" {
                self.call(Request::Tools, "tools.list", json!({}));
                return false;
            }
            if kind == "browser" {
                let action = params["data"]["action"].as_str().unwrap_or_default();
                self.on_browser_action(action);
                return true;
            }
            if kind == "block_updated"
                && let Ok(updated) =
                    serde_json::from_value::<PluginBlockInstance>(params["data"].clone())
            {
                if let Some(slot) = self.plugin_blocks.iter_mut().find(|b| b.id == updated.id) {
                    if *slot == updated {
                        return false;
                    }
                    *slot = updated;
                } else {
                    self.plugin_blocks.push(updated);
                }
                return true;
            }
            if kind == "slot_updated"
                && let Some(plugin_id) = params["data"]["plugin_id"].as_str()
                && let Ok(slot) = serde_json::from_value::<SlotKind>(params["data"]["slot"].clone())
            {
                let root = params["data"]["root"].clone();
                let entry = (plugin_id.to_owned(), root);
                if self.slot_roots.get(&slot) == Some(&entry) {
                    return false;
                }
                self.slot_roots.insert(slot, entry);
                return true;
            }
            if kind == "app_action"
                && let Some(action) = params["data"]["action"].as_str()
            {
                let payload = params["data"]["payload"].clone();
                self.pending_app_actions.push((action.to_owned(), payload));
                return true;
            }
            if kind == "status_updated"
                && let Ok(items) =
                    serde_json::from_value::<Vec<PluginStatusItem>>(params["data"]["items"].clone())
            {
                if self.plugin_status_items == items {
                    return false;
                }
                self.plugin_status_items = items;
                return true;
            }
            if kind == "notification"
                && let Ok(notif) = serde_json::from_value::<PluginNotification>(
                    params["data"]["notification"].clone(),
                )
            {
                self.push_plugin_notification(notif);
                return true;
            }
            if kind == "state"
                && let Some(pid) = params["data"]["plugin_id"].as_str()
                && let Ok(st) =
                    serde_json::from_value::<PluginState>(params["data"]["state"].clone())
                && matches!(st, PluginState::Disabled | PluginState::Crashed)
            {
                self.slot_roots.retain(|_, (owner, _)| owner != pid);
                self.last_slot_state_sent = None;
            }
            self.call(Request::Plugins, "plugin.list", json!({}));
            return true;
        }
        let Some(id) = message["id"].as_u64() else {
            return false;
        };
        let Some(request) = self.pending.remove(&id) else {
            return false;
        };
        let bot_work_form = self.bot_work_form_rpc == Some(id);
        if bot_work_form {
            self.bot_work_form_rpc = None;
        }
        if let Some(error) = message["error"]["message"].as_str() {
            match request {
                // Daemon anterior a esta versão: sem avisos, sem erro na tela.
                Request::Attention => {}
                Request::GithubInstall
                | Request::GithubCheck
                | Request::GithubUpdate
                | Request::GithubEnable
                | Request::PluginSwap => {
                    self.github_busy = false;
                    self.github_error = Some(error.to_owned());
                }
                Request::FluxKey => {
                    self.flux_busy = false;
                    self.flux_error = Some(error.to_owned());
                }
                Request::Memories | Request::MemoryMutate => {
                    self.memory_error = Some(error.to_owned());
                }
                Request::VaultStatus
                | Request::VaultList
                | Request::VaultAudit
                | Request::VaultMutate
                | Request::VaultPendingApprovals => {
                    self.vault_error = Some(error.to_owned());
                }
                Request::BotWorkChanged(_) if bot_work_form => {
                    self.bot_work_form_result = Some((id, Err(error.to_owned())));
                }
                Request::BotWork | Request::BotWorkChanged(_) => {
                    self.bot_work_error = Some(error.to_owned());
                }
                Request::NewSession(_)
                | Request::BotCreated { .. }
                | Request::BotProfile
                | Request::BotSaved => {
                    self.error = Some(error.to_owned());
                }
                Request::AssistantThreadCreated => {
                    self.error = Some(error.to_owned());
                }
                Request::ThreadCreated => {
                    self.error = Some(error.to_owned());
                }
                Request::WsStatus(_) => {
                    self.ws_status = Arc::new(WorkspaceStatus::default());
                }
                Request::GitFlow(_) => {}
                Request::BrowserImport => self.finish_browser_import(Err(error)),
                Request::BrowserClear => self.finish_browser_clear(Some(error)),
                Request::GhOverview(_) | Request::GhDetail(_) | Request::GhDiff(..) => {
                    self.gh.error = Some(error.to_owned());
                }
                // Sem rede o aviso fica para a próxima consulta.
                Request::GhWatch => {}
                Request::GhPrompt(_) => self.gh.error = Some(error.to_owned()),
                Request::GhLog(job) => self.apply_github_log(job, Err(error)),
                Request::GhAction => self.finish_github_action(Some(error)),
                Request::GitCiPrompt { ws, .. } => {
                    self.finish_git_action(&ws, false, Some(error));
                }
                Request::CommitMessage { ws, seq } => {
                    self.finish_commit_message(&ws, seq, Err(error));
                }
                Request::GitAction { ws, commit } => {
                    self.finish_git_action(&ws, commit, Some(error));
                }
                Request::WsDiff(..) => {
                    self.ws_diff_rows = Arc::new(Vec::new());
                }
                Request::WsFiles => {
                    self.ws_files = Arc::new(Vec::new());
                }
                Request::WsFile(ws, path, req_seq) => {
                    let key = (ws.clone(), path.clone());
                    let min_seq = self
                        .last_write_seq
                        .get(&key)
                        .copied()
                        .unwrap_or(0)
                        .max(self.last_read_seq.get(&key).copied().unwrap_or(0));
                    if req_seq < min_seq {
                        return false;
                    }
                    self.last_read_seq.insert(key.clone(), req_seq);
                    if let Some(draft) = self.file_drafts.get_mut(&key) {
                        let lower = error.to_lowercase();
                        if lower.contains("não encontrado") || lower.contains("not found") {
                            draft.status = DraftStatus::Conflict;
                            draft.conflict = Some(FileConflict {
                                reason: tr!(
                                    "O arquivo foi removido no disco.",
                                    "The file was removed from disk."
                                )
                                .into(),
                                actual_version: None,
                                disk_content: None,
                                disk_truncated: false,
                                disk_binary: false,
                                disk_utf8_valid: true,
                            });
                            draft.show_diff = true;
                        } else {
                            draft.error = Some(error.to_owned());
                        }
                    } else if self.selected_files.get(&ws).map(String::as_str)
                        == Some(path.as_str())
                        && self.focused_workspace().as_deref() == Some(ws.as_str())
                    {
                        self.ws_file = None;
                        self.ws_file_ws = Some(ws);
                        self.ws_file_error = Some(error.to_owned());
                    }
                }
                Request::WsFileWrite {
                    ws,
                    orig_path,
                    save_id,
                    create_new,
                    ..
                } => {
                    let key = (ws.clone(), orig_path.clone());
                    if let Some(draft) = self.file_drafts.get_mut(&key)
                        && draft.save_id == Some(save_id)
                    {
                        draft.saving = false;
                        draft.save_id = None;
                        draft.save_content = None;
                        if create_new {
                            draft.save_as_error = Some(error.to_owned());
                        } else {
                            draft.error = Some(error.to_owned());
                        }
                    }
                    if self.closing_save_ids.remove(&save_id) && self.close_pending {
                        self.close_pending = false;
                        self.closing_save_ids.clear();
                        self.close_focus_target = Some(key);
                    }
                }
                Request::SidebarTerminal(ws, req_gen) => {
                    if self.sidebar_terminal_creating.get(&ws) == Some(&req_gen) {
                        self.sidebar_terminal_creating.remove(&ws);
                    }
                    if self.sidebar_terminal_gen.get(&ws).copied().unwrap_or(0) == req_gen {
                        self.sidebar_terminal_errors.insert(ws, error.to_owned());
                    }
                }
                other => {
                    let mut recover_missing_sidebar = false;
                    if let Request::Attach(id) = &other {
                        let id = id.clone();
                        self.screens.remove(&id);
                        self.sizes.remove(&id);
                        if self.active_sidebar_terminal.as_deref() == Some(&id) {
                            self.active_sidebar_terminal = None;
                        }
                        if let Some(ws) = self
                            .sidebar_terminals
                            .iter()
                            .find(|(_, tid)| **tid == id)
                            .map(|(ws, _)| ws.clone())
                        {
                            let lower = error.to_lowercase();
                            if lower.contains("não encontrado") || lower.contains("not found") {
                                recover_missing_sidebar = true;
                                self.sidebar_terminals.remove(&ws);
                                self.terminals.retain(|t| t.id != id);
                                self.sidebar_terminal_attach_backoff.remove(&id);
                                self.sidebar_terminal_errors.remove(&ws);
                                self.mark_prefs_dirty();
                                if self.connected {
                                    self.terminal_list_seq = self.terminal_list_seq.wrapping_add(1);
                                    let seq = self.terminal_list_seq;
                                    self.call(Request::Terminals(seq), "terminal.list", json!({}));
                                }
                            } else {
                                let prev = self
                                    .sidebar_terminal_attach_backoff
                                    .get(&id)
                                    .map(|(_, attempts)| *attempts)
                                    .unwrap_or(0);
                                let next_attempt = prev.saturating_add(1);
                                let wait_ms = (250u64 << prev.min(5)).min(5_000);
                                self.sidebar_terminal_attach_backoff.insert(
                                    id,
                                    (
                                        Instant::now() + Duration::from_millis(wait_ms),
                                        next_attempt,
                                    ),
                                );
                                self.sidebar_terminal_errors.insert(ws, error.to_owned());
                            }
                        }
                    }
                    if !recover_missing_sidebar {
                        self.error = Some(error.to_owned());
                    }
                }
            }
            return true;
        }
        let result = message["result"].take();
        match request {
            Request::Selection => {
                self.copied = result["text"].as_str().map(str::to_owned);
            }
            Request::Projects => {
                let next: Vec<Project> = serde_json::from_value(result).unwrap_or_default();
                let first = !std::mem::replace(&mut self.projects_loaded, true);
                if next == self.projects && !first {
                    return false;
                }
                self.projects = next;
            }
            Request::Workspaces => {
                let next: Vec<Workspace> = serde_json::from_value(result).unwrap_or_default();
                if next == self.workspaces {
                    return false;
                }
                self.workspaces = next;
                let known = |id: &String| self.workspaces.iter().any(|w| &w.id == id);
                if !self.workspace.as_ref().is_some_and(known) {
                    self.workspace = self.workspaces.first().map(|w| w.id.clone());
                }
                self.sync_visible();
                self.open_startup_blocks();
                self.call(
                    Request::Skills,
                    "acp.skills",
                    json!({"workspace_id": self.workspace}),
                );
                self.refresh_review();
            }
            Request::Terminals(list_seq) => {
                let first_load = !self.terminals_loaded;
                self.terminals_loaded = true;
                let mut next: Vec<TerminalInfo> =
                    serde_json::from_value(result).unwrap_or_default();
                let mut changed = first_load || next != self.terminals;
                // Preserva terminais da sidebar recém-criados após o envio deste `terminal.list`.
                for (tid, born) in &self.sidebar_terminal_born_seq {
                    if *born >= list_seq
                        && !next.iter().any(|t| t.id == *tid)
                        && let Some(existing) = self.terminals.iter().find(|t| t.id == *tid)
                    {
                        next.push(existing.clone());
                        changed = true;
                    }
                }
                if !changed {
                    return false;
                }
                self.terminals = next;
                self.reconcile_sidebar_terminals(list_seq);
                self.sync_visible();
                if self.sidebar_terminal_wanted {
                    self.sync_sidebar_terminal(true);
                }
            }
            Request::Attach(id) => {
                self.sidebar_terminal_attach_backoff.remove(&id);
                if let Some(ws) = self
                    .sidebar_terminals
                    .iter()
                    .find(|(_, tid)| **tid == id)
                    .map(|(ws, _)| ws.clone())
                {
                    self.sidebar_terminal_errors.remove(&ws);
                }
                if let Some(screen) = self.screens.get_mut(&id)
                    && let Ok(frame) = serde_json::from_value(result["frame"].clone())
                {
                    screen.apply(frame);
                }
            }
            Request::Created => {
                if let Ok(info) = serde_json::from_value::<TerminalInfo>(result) {
                    let id = info.id.clone();
                    let ws = info.workspace_id.clone();
                    self.terminals.push(info);
                    self.focus_new_tab(&id, ws);
                }
            }
            Request::CommandTerminal(command) => {
                if let Ok(info) = serde_json::from_value::<TerminalInfo>(result) {
                    let id = info.id.clone();
                    let ws = info.workspace_id.clone();
                    self.terminals.push(info);
                    self.focus_new_tab(&id, ws);
                    self.input(&id, command.as_bytes());
                }
            }
            Request::LoginTerminal => {
                if let Ok(info) = serde_json::from_value::<TerminalInfo>(result) {
                    let id = info.id.clone();
                    self.login_terminal = Some(id.clone());
                    self.screens.insert(id.clone(), Screen::default());
                    self.call(
                        Request::Attach(id.clone()),
                        "terminal.attach",
                        json!({"id": id, "grid": true}),
                    );
                }
            }
            Request::SidebarTerminal(ws, req_gen) => {
                if self.sidebar_terminal_creating.get(&ws) == Some(&req_gen) {
                    self.sidebar_terminal_creating.remove(&ws);
                }
                let current_gen = self.sidebar_terminal_gen.get(&ws).copied().unwrap_or(0);
                if let Ok(info) = serde_json::from_value::<TerminalInfo>(result) {
                    let id = info.id.clone();
                    // Resultado obsoleto (ex.: restart disparado enquanto o create anterior estava em voo)
                    // ou duplicado: encerra o PTY órfão imediatamente para não vazar sessão.
                    if req_gen != current_gen
                        || self
                            .sidebar_terminals
                            .get(&ws)
                            .is_some_and(|existing| existing != &id)
                    {
                        if self.connected {
                            self.call(Request::Other, "terminal.kill", json!({"id": id}));
                        }
                        return false;
                    }
                    self.sidebar_terminal_errors.remove(&ws);
                    self.sidebar_terminal_attach_backoff.remove(&id);
                    if !self.terminals.iter().any(|t| t.id == id) {
                        self.terminals.push(info);
                    }
                    self.sidebar_terminals.insert(ws.clone(), id.clone());
                    self.sidebar_terminal_born_seq
                        .insert(id.clone(), self.terminal_list_seq);
                    self.mark_prefs_dirty();
                    if self.sidebar_terminal_wanted
                        && self.focused_workspace().as_deref() == Some(ws.as_str())
                    {
                        self.sync_sidebar_terminal(true);
                    }
                } else if req_gen == current_gen {
                    self.sidebar_terminal_errors.insert(
                        ws,
                        tr!(
                            "Resposta inválida ao criar terminal.",
                            "Invalid response creating terminal."
                        )
                        .into(),
                    );
                }
            }
            Request::Providers => {
                let next: Vec<Provider> = serde_json::from_value(result).unwrap_or_default();
                let mut cache_changed = false;
                for p in &next {
                    if !p.config_options.is_empty()
                        && self.model_cache.get(&p.id) != Some(&p.config_options)
                    {
                        self.model_cache
                            .insert(p.id.clone(), p.config_options.clone());
                        cache_changed = true;
                    }
                }
                if next == self.providers && !cache_changed {
                    return false;
                }
                self.providers = next;
                let flux: Vec<String> = self
                    .chats
                    .keys()
                    .filter(|id| self.thread_of(id).is_some_and(|t| t.provider_id == "flux"))
                    .cloned()
                    .collect();
                for id in flux {
                    if let Some(mut chat) = self.chats.remove(&id) {
                        self.refresh_flux_choices(&mut chat.config_options);
                        self.chats.insert(id, chat);
                    }
                }
            }
            Request::Tools => {
                let next: Vec<AgentTool> = serde_json::from_value(result).unwrap_or_default();
                if next == self.agents {
                    return false;
                }
                let installed =
                    |list: &[AgentTool]| list.iter().map(|a| a.installed).collect::<Vec<_>>();
                if installed(&next) != installed(&self.agents) {
                    self.call(Request::Providers, "acp.providers", json!({}));
                }
                self.agents = next;
            }
            Request::FluxKey => {
                self.flux_busy = false;
                self.flux = serde_json::from_value(result).unwrap_or_default();
                self.call(Request::Providers, "acp.providers", json!({}));
            }
            Request::FluxStatus => {
                let next = serde_json::from_value(result).unwrap_or_default();
                if next == self.flux {
                    return false;
                }
                self.flux = next;
            }
            Request::Reserve => {
                self.reserve = serde_json::from_value(result).unwrap_or_default();
            }
            Request::ComputerAlways => {
                self.computer_always = result["always"] == true;
            }
            Request::Usage => {
                self.usage_loading = false;
                self.usage = serde_json::from_value(result).unwrap_or_default();
            }
            Request::AccountAdded => {
                self.error = None;
                if let Ok(cmd) =
                    serde_json::from_value::<Vec<String>>(result["login_command"].clone())
                    && !cmd.is_empty()
                {
                    if let Some(old) = self.login_terminal.take() {
                        self.screens.remove(&old);
                        self.call(Request::Other, "terminal.kill", json!({"id": old}));
                    }
                    let params = json!({"workspace_id": self.workspace, "command": cmd});
                    self.call(Request::LoginTerminal, "terminal.create", params);
                }
                self.call(Request::Providers, "acp.providers", json!({}));
            }
            Request::Threads => {
                let mut threads: Vec<Thread> = serde_json::from_value(result).unwrap_or_default();
                for t in &mut threads {
                    if let Some(target) = self.switching_provider.get(&t.id) {
                        t.provider_id = target.clone();
                    }
                }
                if threads == self.threads {
                    if self.assistant_open && self.ensure_assistant_loaded() {
                        return true;
                    }
                    return false;
                }
                self.threads = threads;
                self.sync_visible();
                if self.assistant_open {
                    self.ensure_assistant_loaded();
                }
            }
            Request::SubagentOpened => {
                if let Ok(thread) = serde_json::from_value::<Thread>(result) {
                    let id = thread.id.clone();
                    let ws = Some(thread.workspace_id.clone());
                    if !self.threads.iter().any(|t| t.id == id) {
                        self.threads.push(thread);
                    }
                    self.ensure_chat_loaded(&id);
                    self.focus_new_tab(&id, ws);
                }
            }
            Request::SetProvider(id) => {
                self.switching_provider.remove(&id);
            }
            Request::ThreadCreated => {
                if let Ok(thread) = serde_json::from_value::<Thread>(result) {
                    let id = thread.id.clone();
                    let ws = Some(thread.workspace_id.clone());
                    self.threads.push(thread);
                    if let Some(oid) = self.preferred_orchestrator.clone()
                        && self
                            .orchestrators
                            .iter()
                            .any(|o| o.id == oid && o.error.is_none())
                    {
                        self.select_orchestrator_no_cx(&id, &oid);
                    }
                    self.focus_new_tab(&id, ws);
                }
            }
            Request::BotCreated { animal, interview } => {
                if let Ok(thread) = serde_json::from_value::<Thread>(result) {
                    // O evento `bot_created` pode ter chegado antes da resposta.
                    if !self.bot_threads.iter().any(|bot| bot.id == thread.id) {
                        self.bot_threads.push(thread.clone());
                    }
                    if !self.threads.iter().any(|t| t.id == thread.id) {
                        self.threads.push(thread.clone());
                    }
                    self.created_bot = Some((thread.id, animal, interview));
                }
            }
            Request::NewSession(id) => {
                if let Some(chat) = self.chats.get_mut(&id) {
                    chat.context_from = result["context_from"].as_u64().unwrap_or(0) as u32;
                    chat.context_used = 0;
                    chat.context_cost_usd = None;
                    chat.version += 1;
                }
            }
            Request::AssistantThreadCreated => {
                if let Ok(thread) = serde_json::from_value::<Thread>(result) {
                    let id = thread.id.clone();
                    self.threads.push(thread);
                    self.assistant_thread_id = Some(id.clone());
                    self.mark_prefs_dirty();
                    if let Some(oid) = self.preferred_orchestrator.clone()
                        && self
                            .orchestrators
                            .iter()
                            .any(|o| o.id == oid && o.error.is_none())
                    {
                        self.select_orchestrator_no_cx(&id, &oid);
                    }
                    self.ensure_chat_loaded(&id);
                }
            }
            request @ (Request::BotWork | Request::BotWorkChanged(_)) => {
                if bot_work_form {
                    self.bot_work_form_result = Some((id, Ok(())));
                }
                if let Request::BotWorkChanged(Some((draft, key))) = request
                    && self.bot_work_handoff_keys.get(&draft) == Some(&key)
                {
                    self.bot_work_handoff_keys.remove(&draft);
                }
                if let Ok(work) = serde_json::from_value::<flux_protocol::BotWork>(result)
                    && self.bot_work_watch.as_deref() == Some(&work.thread_id)
                {
                    self.bot_work = Some(work);
                }
            }
            Request::BotProfile => {
                self.bot_profile = serde_json::from_value(result).ok();
            }
            Request::BotSaved => {
                self.bot_saved = true;
                self.call(Request::BotThreads, "acp.bot_list", json!({}));
            }
            Request::BotThreads => {
                if let Ok(list) = serde_json::from_value(result) {
                    self.bot_threads = list;
                    if self
                        .bot_work_watch
                        .as_ref()
                        .is_some_and(|id| !self.bot_threads.iter().any(|b| &b.id == id))
                    {
                        self.bot_work_watch = None;
                        self.bot_work = None;
                    }
                    for bot in &self.bot_threads {
                        if let Some(thread) = self.threads.iter_mut().find(|t| t.id == bot.id) {
                            *thread = bot.clone();
                        }
                    }
                }
            }
            Request::PendingQuestions => {
                if let Ok(list) = serde_json::from_value::<Vec<QuestionRequest>>(result) {
                    self.pending_questions.clear();
                    for req in list {
                        self.pending_questions.insert(req.thread_id.clone(), req);
                    }
                }
            }
            Request::PendingCredentials => {
                self.pending_credentials.clear();
                crate::blocks::credentials::zeroize_map(&mut self.credential_tokens);
                let mut result = result;
                if let Some(list) = result.as_array_mut() {
                    for item in list {
                        if let Ok(req) =
                            serde_json::from_value::<CredentialRequest>(item["request"].take())
                        {
                            if let Value::String(tok) = item["auth_token"].take() {
                                self.credential_tokens.insert(req.request_id.clone(), tok);
                            }
                            self.pending_credentials
                                .entry(req.thread_id.clone())
                                .or_default()
                                .push(req);
                        }
                    }
                }
                link::zeroize_json(&mut result);
            }
            Request::PendingWorktrees => {
                self.pending_worktrees.clear();
                if let Ok(list) = serde_json::from_value::<Vec<WorktreeApprovalRequest>>(result) {
                    for req in list {
                        self.pending_worktrees
                            .entry(req.thread_id.clone())
                            .or_default()
                            .push(req);
                    }
                }
            }
            Request::Followups => {
                if let Ok(list) = serde_json::from_value::<Vec<FollowupTask>>(result) {
                    self.followups.clear();
                    for task in list {
                        self.upsert_followup(task);
                    }
                }
            }
            Request::Subagents => {
                if let Ok(list) = serde_json::from_value::<Vec<SubagentInfo>>(result) {
                    self.subagents.clear();
                    for info in list {
                        self.upsert_subagent(info);
                    }
                }
            }
            Request::History(id) => {
                if self.assistant_thread_id.as_deref() == Some(id.as_str()) {
                    self.call(Request::BotThreads, "acp.bot_list", json!({}));
                }
                if let Ok(tasks) =
                    serde_json::from_value::<Vec<SubagentInfo>>(result["subagents"].clone())
                {
                    self.subagents.insert(id.clone(), tasks);
                }
                if let Ok(items) =
                    serde_json::from_value::<Vec<QueuedPrompt>>(result["queued_prompts"].clone())
                {
                    if items.is_empty() {
                        self.queued_prompts.remove(&id);
                    } else {
                        self.queued_prompts.insert(id.clone(), items);
                    }
                }
                if !self.threads.iter().any(|t| t.id == id)
                    && let Ok(thread) = serde_json::from_value::<Thread>(result["thread"].clone())
                {
                    self.side_threads.insert(id.clone(), thread);
                }
                let provider_id = self.thread_of(&id).map(|t| t.provider_id);
                if let Some(mut chat) = self.chats.remove(&id) {
                    chat.load(&result);
                    if provider_id.as_deref() == Some("flux") {
                        self.refresh_flux_choices(&mut chat.config_options);
                    }
                    if let Some(pid) = provider_id {
                        if !chat.config_options.is_empty() {
                            self.model_cache.insert(pid, chat.config_options.clone());
                        } else if let Some(cached) = self.model_cache.get(&pid) {
                            chat.config_options = cached.clone();
                        }
                    }
                    self.chats.insert(id, chat);
                }
            }
            Request::Diff(id, turn) => {
                if let Some(chat) = self.chats.get_mut(&id) {
                    let patch = result["patch"].as_str().unwrap_or_default();
                    chat.set_diff(turn, Some(patch.to_owned()));
                }
            }
            Request::Rewound(id) => {
                self.error = None;
                self.refresh_review();
                self.restore_prompt = result["prompt"].as_str().map(|prompt| {
                    let attachments =
                        serde_json::from_value(result["attachments"].clone()).unwrap_or_default();
                    (id.clone(), prompt.to_owned(), attachments)
                });
                self.chats.insert(id.clone(), Chat::default());
                let params = json!({"thread_id": id});
                self.call(Request::History(id), "acp.thread_history", params);
            }
            Request::Reverted => {
                self.error = None;
                self.refresh_review();
            }
            Request::AddProject => {
                self.error = None;
                self.refresh();
            }
            Request::WsStatus(ws) => {
                if self.focused_workspace().as_deref() != Some(ws.as_str()) {
                    return false;
                }
                if let Ok(status) = serde_json::from_value::<WorkspaceStatus>(result) {
                    // Resposta de outra conversa da mesma pasta: já não vale.
                    if status
                        .agent
                        .as_ref()
                        .is_some_and(|p| Some(&p.thread_id) != self.focused.as_ref())
                    {
                        return false;
                    }
                    // A branch gravada envelhece quando se troca de branch fora do Flux.
                    let renamed = self
                        .workspaces
                        .iter_mut()
                        // Em outra worktree, a branch é de lá, não desta pasta.
                        .find(|w| status.agent.is_none() && w.id == ws && w.branch != status.branch)
                        .map(|w| w.branch = status.branch.clone())
                        .is_some();
                    if let Some(focused) = self.focused.clone() {
                        match &status.agent {
                            Some(place) => {
                                self.agent_places
                                    .insert(place.thread_id.clone(), place.clone());
                            }
                            None => {
                                self.agent_places.remove(&focused);
                            }
                        }
                    }
                    if *self.ws_status == status && !renamed {
                        return false;
                    }
                    let shown = self.review_dir();
                    self.ws_status = Arc::new(status);
                    // A pasta mudou: o diff aberto era da anterior.
                    if self.review_dir() != shown {
                        self.ws_diff_rows = Arc::new(Vec::new());
                        self.select_diff_file(None);
                    }
                }
            }
            Request::GitFlow(ws) => self.apply_git_flow(&ws, result),
            Request::GhOverview(ws) => self.apply_github_overview(&ws, result),
            Request::GhDetail(view) => self.apply_github_detail(view, result),
            Request::GhDiff(number, head) => self.apply_github_diff(number, head, result),
            Request::GhLog(job) => self.apply_github_log(job, Ok(result)),
            Request::GhAction => self.finish_github_action(None),
            Request::GhPrompt(thread) => self.apply_github_prompt(thread, result),
            Request::GhWatch => self.apply_github_watch(result),
            Request::GitCiPrompt { ws, thread } => {
                self.finish_git_action(&ws, false, None);
                if self
                    .threads
                    .iter()
                    .any(|t| t.id == thread && t.workspace_id == ws)
                    && let Some(prompt) = result["prompt"].as_str().filter(|text| !text.is_empty())
                {
                    self.prompt(&thread, prompt, &[]);
                }
            }
            Request::CommitMessage { ws, seq } => {
                let message = result["message"].as_str().unwrap_or_default();
                self.finish_commit_message(&ws, seq, Ok(message));
            }
            Request::GitAction { ws, commit } => self.finish_git_action(&ws, commit, None),
            Request::WsFiles => {
                if let Ok(files) = serde_json::from_value::<Vec<String>>(result) {
                    self.ws_files = Arc::new(files);
                }
            }
            Request::WsDiff(path, seq) => {
                if seq != self.diff_seq {
                    return false;
                }
                let patch = result["patch"].as_str().unwrap_or_default();
                let rows = parse_unified_diff(patch);
                if self.ws_diff_path == path && *self.ws_diff_rows == rows {
                    return false;
                }
                self.ws_diff_path = path;
                self.ws_diff_rows = Arc::new(rows);
            }
            Request::WsFile(ws, path, req_seq) => {
                let key = (ws.clone(), path.clone());
                let min_seq = self
                    .last_write_seq
                    .get(&key)
                    .copied()
                    .unwrap_or(0)
                    .max(self.last_read_seq.get(&key).copied().unwrap_or(0));
                if req_seq < min_seq {
                    return false;
                }
                self.last_read_seq.insert(key.clone(), req_seq);
                match serde_json::from_value::<FileContent>(result) {
                    Ok(file) => {
                        if let Some(draft) = self.file_drafts.get_mut(&key) {
                            if file.version.as_deref() != Some(draft.base_version.as_str()) {
                                let reason = if file.truncated {
                                    tr!(
                                        "O arquivo no disco passou de 512 KiB.",
                                        "The file on disk now exceeds 512 KiB."
                                    )
                                    .to_owned()
                                } else if file.binary {
                                    tr!(
                                        "O arquivo no disco agora é binário.",
                                        "The file on disk is now binary."
                                    )
                                    .to_owned()
                                } else if !file.utf8_valid {
                                    tr!(
                                        "O arquivo no disco não é UTF-8 válido.",
                                        "The file on disk is not valid UTF-8."
                                    )
                                    .to_owned()
                                } else if let Some(ro) = &file.readonly_reason {
                                    ro.clone()
                                } else {
                                    "O arquivo mudou no disco.".to_owned()
                                };
                                draft.status = DraftStatus::Conflict;
                                draft.conflict = Some(FileConflict {
                                    reason,
                                    actual_version: file.version.clone(),
                                    disk_content: if file.binary {
                                        None
                                    } else {
                                        Some(file.content.clone())
                                    },
                                    disk_truncated: file.truncated,
                                    disk_binary: file.binary,
                                    disk_utf8_valid: file.utf8_valid,
                                });
                                draft.show_diff = true;
                            }
                            if self.selected_files.get(&ws).map(String::as_str)
                                == Some(path.as_str())
                                && self.focused_workspace().as_deref() == Some(ws.as_str())
                            {
                                self.ws_file = Some(Arc::new(file));
                                self.ws_file_ws = Some(ws);
                                self.ws_file_error = None;
                            }
                        } else if self.selected_files.get(&ws).map(String::as_str)
                            == Some(path.as_str())
                            && self.focused_workspace().as_deref() == Some(ws.as_str())
                        {
                            self.ws_file = Some(Arc::new(file));
                            self.ws_file_ws = Some(ws);
                            self.ws_file_error = None;
                        }
                    }
                    Err(err) => {
                        let msg = trf!(
                            "Resposta inválida do daemon ao ler arquivo: {}",
                            "Invalid response from daemon reading file: {}",
                            err
                        );
                        if let Some(draft) = self.file_drafts.get_mut(&key) {
                            draft.error = Some(msg);
                        } else if self.selected_files.get(&ws).map(String::as_str)
                            == Some(path.as_str())
                            && self.focused_workspace().as_deref() == Some(ws.as_str())
                        {
                            self.ws_file = None;
                            self.ws_file_ws = Some(ws);
                            self.ws_file_error = Some(msg);
                        }
                    }
                }
            }
            Request::WsFileWrite {
                ws,
                orig_path,
                target_path,
                save_id,
                create_new,
            } => match serde_json::from_value::<FileWriteResult>(result) {
                Ok(outcome) => {
                    self.apply_file_write_result(
                        ws,
                        orig_path,
                        target_path,
                        save_id,
                        create_new,
                        outcome,
                    );
                }
                Err(err) => {
                    let key = (ws.clone(), orig_path.clone());
                    let msg = trf!(
                        "Resposta inválida do daemon ao salvar arquivo: {}",
                        "Invalid response from daemon saving file: {}",
                        err
                    );
                    if let Some(draft) = self.file_drafts.get_mut(&key)
                        && draft.save_id == Some(save_id)
                    {
                        draft.saving = false;
                        draft.save_id = None;
                        draft.save_content = None;
                        if create_new {
                            draft.save_as_error = Some(msg);
                        } else {
                            draft.error = Some(msg);
                        }
                    }
                    if self.closing_save_ids.remove(&save_id) && self.close_pending {
                        self.close_pending = false;
                        self.closing_save_ids.clear();
                        self.close_focus_target = Some(key);
                    }
                }
            },
            Request::Branches(project) => {
                if let Ok(branches) = serde_json::from_value(result) {
                    self.branches.insert(project, branches);
                }
            }
            Request::WsCreated => {
                self.error = None;
                let setup = self.pending_setup.take();
                if let Ok(ws) = serde_json::from_value::<Workspace>(result) {
                    self.workspace = Some(ws.id.clone());
                    let worktree = ws.is_worktree;
                    let id = ws.id.clone();
                    self.workspaces.push(ws);
                    self.sync_visible();
                    // A branch escolhida abre já como um card de conversa.
                    if worktree {
                        self.new_default_thread();
                        if let Some(setup) = setup {
                            self.run_setup(&id, &setup);
                        }
                    }
                } else {
                    self.refresh();
                }
            }
            Request::ThreadMoved(id) => {
                self.error = None;
                let setup = self.pending_setup.take();
                let Ok(ws) = serde_json::from_value::<Workspace>(result["workspace"].clone())
                else {
                    return false;
                };
                if !self.workspaces.iter().any(|w| w.id == ws.id) {
                    self.workspaces.push(ws.clone());
                }
                if let Some(thread) = self.threads.iter_mut().find(|t| t.id == id) {
                    thread.workspace_id = ws.id.clone();
                }
                self.agent_places.remove(&id);
                if self.focused.as_deref() == Some(id.as_str()) {
                    self.workspace = Some(ws.id.clone());
                    self.reset_review_for_workspace();
                }
                self.sync_visible();
                if result["created"].as_bool() == Some(true)
                    && let Some(setup) = setup
                {
                    self.run_setup(&ws.id, &setup);
                }
                self.refresh();
                self.refresh_branches(ws.project_id);
            }
            Request::ComputerStopped => {}
            Request::Reloaded => {
                self.call(Request::Plugins, "plugin.reload", json!({}));
                self.call(Request::Orchestrators, "orchestrator.reload", json!({}));
                self.load_all();
            }
            Request::WsRemoved => {
                self.error = None;
                self.refresh();
            }
            Request::Skills => {
                if let Ok(skills) = serde_json::from_value::<Vec<ChatCommand>>(result) {
                    self.skills = skills;
                }
            }
            Request::BrowserData => self.apply_browser_data(result),
            Request::BrowserImport => self.finish_browser_import(Ok(result)),
            Request::BrowserClear => self.finish_browser_clear(None),
            Request::BotAccess => self.apply_bot_access(result),
            Request::Official => {
                let next: Vec<OfficialPlugin> = serde_json::from_value(result).unwrap_or_default();
                if next == self.official {
                    return false;
                }
                self.official = next;
                self.refresh_browser_data();
                if !self.browser_live() {
                    self.stop_browser_stream();
                }
            }
            Request::Plugins => {
                let next: Vec<PluginInfo> = serde_json::from_value(result).unwrap_or_default();
                if next == self.plugins {
                    return false;
                }
                self.plugins = next;
                self.sync_visible();
                self.open_startup_blocks();
                self.call(
                    Request::Skills,
                    "acp.skills",
                    json!({"workspace_id": self.workspace}),
                );
            }
            Request::GithubInstall => {
                self.github_busy = false;
                self.github_installed = Some(result);
                self.call(Request::Plugins, "plugin.list", json!({}));
            }
            Request::GithubCheck => {
                self.github_busy = false;
                self.github_updates = result.as_array().cloned().unwrap_or_default();
            }
            Request::GithubUpdate => {
                self.github_busy = false;
                self.call(Request::Plugins, "plugin.list", json!({}));
                self.github_check();
            }
            Request::PluginSwap => {
                self.github_busy = false;
                self.call(Request::Plugins, "plugin.list", json!({}));
            }
            Request::GithubEnable => {
                self.github_busy = false;
                self.github_installed = None;
                self.call(Request::Plugins, "plugin.list", json!({}));
            }
            Request::Orchestrators => {
                let next: Vec<OrchestratorSpec> =
                    serde_json::from_value(result).unwrap_or_default();
                if next == self.orchestrators {
                    return false;
                }
                self.apply_orchestrators(next);
            }
            Request::Memories => {
                let next: Vec<MemoryEntry> = serde_json::from_value(result).unwrap_or_default();
                self.memory_error = None;
                if next == self.memories {
                    return false;
                }
                self.memories = next;
            }
            Request::MemoryMutate => {
                self.memory_error = None;
                self.call(Request::Memories, "memory.list", json!({}));
            }
            Request::VaultStatus => {
                if let Ok(status) = serde_json::from_value::<VaultBackendStatus>(result) {
                    self.vault_status = status;
                }
            }
            Request::VaultList => {
                if let Ok(entries) = serde_json::from_value::<Vec<VaultEntry>>(result) {
                    self.vault_entries = entries;
                    self.vault_error = None;
                }
            }
            Request::VaultAudit => {
                if let Ok(audit) = serde_json::from_value::<Vec<VaultAuditEntry>>(result) {
                    self.vault_audit = audit;
                }
            }
            Request::VaultMutate => {
                self.vault_error = None;
                self.call(Request::VaultStatus, "vault.status", json!({}));
                self.call(Request::VaultList, "vault.list", json!({}));
                self.call(Request::VaultAudit, "vault.audit", json!({ "limit": 50 }));
            }
            Request::VaultPendingApprovals => {
                self.pending_vault_approvals.clear();
                crate::blocks::credentials::zeroize_map(&mut self.vault_tokens);
                let mut result = result;
                if let Some(list) = result.as_array_mut() {
                    for item in list {
                        if let Ok(req) =
                            serde_json::from_value::<VaultApprovalRequest>(item["request"].take())
                        {
                            if let Value::String(tok) = item["auth_token"].take() {
                                self.vault_tokens.insert(req.request_id.clone(), tok);
                            }
                            self.pending_vault_approvals
                                .entry(req.thread_id.clone())
                                .or_default()
                                .push(req);
                        }
                    }
                }
                link::zeroize_json(&mut result);
            }
            Request::PluginBlocks => {
                if let Ok(blocks) = serde_json::from_value::<Vec<PluginBlockInstance>>(result) {
                    self.plugin_blocks = blocks;
                    self.blocks_loaded = true;
                    self.sync_visible();
                    self.open_startup_blocks();
                }
            }
            Request::PluginStatusItems => {
                if let Ok(items) = serde_json::from_value::<Vec<PluginStatusItem>>(result) {
                    self.plugin_status_items = items;
                }
            }
            Request::PluginBlockOpened => {
                self.error = None;
                if let Ok(inst) = serde_json::from_value::<PluginBlockInstance>(result) {
                    if inst.kind == "tui" {
                        if let Some(tid) = inst.terminal_id {
                            self.preferred_active = Some(tid.clone());
                            self.active = Some(tid.clone());
                            self.focused = Some(tid);
                            self.refresh();
                        }
                    } else {
                        let place = self.place_for(&inst.plugin_id, &inst.block_id);
                        let id = inst.id.clone();
                        let ws = inst.workspace_id.clone();
                        // O primeiro `ui/update` pode ter chegado antes desta resposta.
                        if !self.plugin_blocks.iter().any(|b| b.id == id) {
                            self.plugin_blocks.push(inst);
                        }
                        if place == dock::Place::Tab {
                            self.focus_new_tab(&id, ws.or_else(|| self.workspace.clone()));
                        } else {
                            self.dock_active.insert(place, id);
                            self.sync_visible();
                        }
                    }
                }
            }
            Request::Attention => return self.set_attention(result),
            Request::Other => return false,
        }
        true
    }
}
