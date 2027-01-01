//! Contas, conversas, memória e cofre.

use super::*;

impl Store {
    pub fn refresh_usage(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.connected {
            self.usage_loading = true;
            self.call(Request::Usage, "acp.usage", json!({"force": force}));
            cx.notify();
        }
    }

    pub fn add_account(&mut self, base: &str, name: &str) {
        let params = json!({"base": base, "name": name});
        self.call(Request::AccountAdded, "acp.account_add", params);
    }

    /// Roda `flux agent …` no terminal de login: a chave é digitada lá, oculta.
    pub fn flux_login(&mut self, method: &str, cx: &mut Context<Self>) {
        let Some(binary) = self
            .providers
            .iter()
            .find(|p| p.id == "flux")
            .and_then(|p| p.command.first())
            .cloned()
        else {
            return;
        };
        if let Some(old) = self.login_terminal.take() {
            self.screens.remove(&old);
            self.call(Request::Other, "terminal.kill", json!({"id": old}));
        }
        let command = [binary.as_str(), "agent", "login", method];
        let params = json!({"workspace_id": self.workspace, "command": command});
        self.call(Request::LoginTerminal, "terminal.create", params);
        cx.notify();
    }

    /// A chave vai pelo canal privado da janela; o daemon confere com o provedor antes de gravar.
    pub fn set_flux_key(&mut self, provider: &str, key: &str, base_url: &str) {
        if self.connected && self.ui_privileged && !self.flux_busy {
            self.flux_busy = true;
            self.flux_error = None;
            self.call(
                Request::FluxKey,
                "acp.flux_set_key",
                json!({"provider": provider, "key": key, "base_url": base_url}),
            );
        }
    }

    pub fn flux_logout(&mut self, id: &str) {
        if self.connected && self.ui_privileged {
            self.call(Request::FluxStatus, "acp.flux_logout", json!({"id": id}));
        }
    }

    /// `None` volta a escolher em cada conversa.
    pub fn set_flux_model(&mut self, model: Option<&str>) {
        if self.connected && self.ui_privileged {
            self.call(
                Request::FluxStatus,
                "acp.flux_model_set",
                json!({"model": model}),
            );
            self.call(Request::Providers, "acp.providers", json!({}));
        }
    }

    pub fn close_login_terminal(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.login_terminal.take() {
            self.screens.remove(&id);
            self.sizes.remove(&id);
            self.call(Request::Other, "terminal.kill", json!({"id": id}));
            self.call(Request::Providers, "acp.providers", json!({}));
            self.call(Request::Usage, "acp.usage", json!({"force": true}));
            cx.notify();
        }
    }

    pub(crate) fn load_reserve(&mut self) {
        if self.connected {
            self.call(Request::Reserve, "acp.reserve_get", json!({}));
        }
    }

    /// `None` grava "Nenhum". O daemon só aceita pelo canal privado desta janela.
    pub fn set_reserve(&mut self, provider: Option<&str>, model: Option<&str>) {
        if self.connected && self.ui_privileged {
            self.call(
                Request::Reserve,
                "acp.reserve_set",
                json!({"provider": provider, "model": model}),
            );
        }
    }

    /// O daemon só aceita a troca pelo canal privado desta janela.
    pub fn set_computer_always(&mut self, always: bool) {
        if self.connected && self.ui_privileged {
            self.call(
                Request::ComputerAlways,
                "computer.always_set",
                json!({"always": always}),
            );
        }
    }

    pub fn remove_account(&mut self, id: &str, cx: &mut Context<Self>) {
        // Remoção otimista imediata na UI; limpeza do diretório ocorre em background no daemon.
        self.providers.retain(|p| p.id != id);
        self.usage.retain(|u| u.provider_id != id);
        self.call(Request::Other, "acp.account_remove", json!({"id": id}));
        self.call(Request::Providers, "acp.providers", json!({}));
        cx.notify();
    }

    pub fn new_cli_terminal(&mut self, command: Vec<String>, provider_id: Option<String>) {
        let mut params = json!({"workspace_id": self.workspace, "command": command});
        if let Some(pid) = provider_id {
            params["provider_id"] = json!(pid);
        }
        self.call(Request::Created, "terminal.create", params);
    }

    /// Abre uma nova conversa usando o provedor padrão salvo no daemon.
    pub fn new_default_thread(&mut self) {
        if self.workspace.is_none() {
            return;
        }
        let params = json!({"workspace_id": self.workspace});
        self.call(Request::ThreadCreated, "acp.thread_create", params);
    }

    pub fn delete_thread(&mut self, id: &str, cx: &mut Context<Self>) {
        let params = json!({"thread_id": id});
        // A worktree sem conversa é apagada junto: a lista de locais se atualiza.
        self.call(Request::WsRemoved, "acp.thread_delete", params);
        self.threads.retain(|t| t.id != id);
        self.bot_threads.retain(|t| t.id != id);
        self.chats.remove(id);
        if self.thread_orchestrators.remove(id).is_some() {
            self.mark_prefs_dirty();
        }
        if self.assistant_thread_id.as_deref() == Some(id) {
            self.assistant_thread_id = None;
            self.mark_prefs_dirty();
        }
        self.sync_visible();
        cx.notify();
    }

    /// Cria uma thread ACP dedicada ao assistente global usando um workspace real existente,
    /// sem substituir a aba ativa do projeto.
    pub fn start_assistant_thread(&mut self, cx: &mut Context<Self>) {
        if self
            .assistant_thread_id
            .as_deref()
            .is_some_and(|id| self.threads.iter().any(|t| t.id == id))
            || self
                .pending
                .values()
                .any(|request| matches!(request, Request::AssistantThreadCreated))
        {
            return;
        }
        let ws = self
            .workspace
            .clone()
            .or_else(|| self.workspaces.first().map(|w| w.id.clone()));
        let Some(ws_id) = ws else {
            return;
        };
        let params = json!({"workspace_id": ws_id});
        self.call(Request::AssistantThreadCreated, "acp.thread_create", params);
        cx.notify();
    }

    pub fn create_bot(
        &mut self,
        name: &str,
        role: &str,
        instructions: &str,
        project: Option<&str>,
        animal: String,
    ) {
        let Some(parent) = self.assistant_thread_id.clone() else {
            return;
        };
        let mut params = json!({
            "parent_thread_id": parent,
            "name": name,
            "role": role,
            "instructions": instructions,
        });
        if let Some(project) = project {
            params["project_id"] = json!(project);
        }
        let interview = instructions.is_empty();
        self.call(
            Request::BotCreated { animal, interview },
            "acp.bot_create",
            params,
        );
    }

    pub fn load_bot_work(&mut self, id: &str) {
        self.bot_work_watch = Some(id.to_owned());
        self.bot_work_error = None;
        self.call(Request::BotWork, "acp.bot_work", json!({"thread_id":id}));
    }

    pub fn bot_work_action(&mut self, id: &str, mut params: serde_json::Value) -> Option<u64> {
        self.bot_work_error = None;
        if !self.connected {
            self.bot_work_error =
                Some(tr!("Desconectado do daemon.", "Disconnected from daemon.").into());
            return None;
        }
        let handoff = if matches!(params["action"].as_str(), Some("delegate" | "code_run")) {
            let draft = (
                id.to_owned(),
                if params["action"] == "code_run" {
                    "@code"
                } else {
                    params["target_thread_id"].as_str()?
                }
                .to_owned(),
                params["task"].as_str()?.to_owned(),
            );
            let key = self
                .bot_work_handoff_keys
                .entry(draft.clone())
                .or_insert_with(|| {
                    let time = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos();
                    format!("app-{}-{time:x}-{}", std::process::id(), self.next_id)
                })
                .clone();
            params["request_key"] = json!(key);
            Some((draft, key))
        } else {
            None
        };
        params["thread_id"] = json!(id);
        self.call(
            Request::BotWorkChanged(handoff),
            "acp.bot_work_action",
            params,
        );
        Some(self.next_id)
    }

    pub fn submit_bot_work_form(&mut self, id: &str, params: serde_json::Value) -> Option<u64> {
        let request = self.bot_work_action(id, params)?;
        self.bot_work_form_rpc = Some(request);
        self.bot_work_form_result = None;
        Some(request)
    }

    pub fn load_bot_profile(&mut self, id: &str) {
        self.bot_profile = None;
        self.bot_saved = false;
        self.call(Request::BotProfile, "acp.bot_get", json!({"thread_id": id}));
    }

    pub fn update_bot(
        &mut self,
        id: &str,
        name: &str,
        role: &str,
        instructions: &str,
        memory: &str,
        project: Option<&str>,
    ) {
        self.error = None;
        self.call(
            Request::BotSaved,
            "acp.bot_update",
            json!({
                "thread_id": id,
                "name": name,
                "role": role,
                "instructions": instructions,
                "memory": memory,
                "project_id": project,
            }),
        );
    }

    pub fn new_session(&mut self, id: &str) {
        self.call(
            Request::NewSession(id.to_owned()),
            "acp.thread_new_session",
            json!({"thread_id": id}),
        );
    }

    pub fn ensure_chat_loaded(&mut self, id: &str) -> bool {
        if !self.connected || self.chats.contains_key(id) {
            return false;
        }
        self.chats.insert(id.to_owned(), Chat::default());
        self.call(
            Request::History(id.to_owned()),
            "acp.thread_history",
            json!({"thread_id": id}),
        );
        true
    }

    pub fn ensure_assistant_loaded(&mut self) -> bool {
        if let Some(tid) = self.assistant_thread_id.clone()
            && self.threads.iter().any(|t| t.id == tid)
        {
            return self.ensure_chat_loaded(&tid);
        }
        false
    }

    pub fn set_memory_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.memory_enabled != enabled {
            self.memory_enabled = enabled;
            self.mark_prefs_dirty();
            cx.notify();
        }
    }

    pub fn refresh_memories(&mut self) {
        if self.connected && self.ui_privileged {
            self.call(Request::Memories, "memory.list", json!({}));
        }
    }

    pub fn create_memory(
        &mut self,
        scope: MemoryScope,
        project_id: Option<String>,
        content: String,
        confirmed: bool,
    ) {
        if !self.connected {
            self.memory_error =
                Some(tr!("Sem conexão com o daemon.", "No connection to the daemon.").into());
            return;
        }
        let mut params = json!({
            "scope": scope.as_str(),
            "content": content,
            "confirmed": confirmed,
        });
        if let Some(pid) = project_id {
            params["project_id"] = json!(pid);
        }
        self.call(Request::MemoryMutate, "memory.create", params);
    }

    pub fn update_memory(&mut self, id: String, content: String, confirmed: bool) {
        if !self.connected {
            self.memory_error =
                Some(tr!("Sem conexão com o daemon.", "No connection to the daemon.").into());
            return;
        }
        self.call(
            Request::MemoryMutate,
            "memory.update",
            json!({
                "id": id,
                "content": content,
                "confirmed": confirmed,
            }),
        );
    }

    pub fn delete_memory(&mut self, id: String) {
        if !self.connected {
            self.memory_error =
                Some(tr!("Sem conexão com o daemon.", "No connection to the daemon.").into());
            return;
        }
        self.call(Request::MemoryMutate, "memory.delete", json!({ "id": id }));
    }

    pub fn refresh_vault(&mut self) {
        if self.connected && self.ui_privileged {
            self.call(Request::VaultStatus, "vault.status", json!({}));
            self.call(Request::VaultList, "vault.list", json!({}));
            self.call(
                Request::VaultPendingApprovals,
                "vault.pending_approvals",
                json!({}),
            );
        }
    }

    pub fn refresh_vault_audit(&mut self) {
        if self.connected && self.ui_privileged {
            self.call(Request::VaultAudit, "vault.audit", json!({ "limit": 50 }));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_vault_entry(
        &mut self,
        name: String,
        scope: MemoryScope,
        project_id: Option<String>,
        allowed_providers: Vec<String>,
        destination: String,
        command: Vec<String>,
        field_name: String,
        mut field_value: String,
        policy: VaultPolicy,
    ) {
        if !self.connected || !self.ui_privileged {
            crate::blocks::credentials::zeroize_string(&mut field_value);
            self.vault_error = Some(
                tr!(
                    "Canal privado da UI indisponível.",
                    "UI private channel unavailable."
                )
                .into(),
            );
            return;
        }
        let mut values = serde_json::Map::new();
        values.insert(
            field_name.clone(),
            Value::String(std::mem::take(&mut field_value)),
        );
        let mut field_spec = serde_json::Map::new();
        field_spec.insert("name".into(), Value::String(field_name.clone()));
        field_spec.insert("label".into(), Value::String(field_name));
        field_spec.insert("secret".into(), Value::Bool(true));
        field_spec.insert("required".into(), Value::Bool(true));
        let mut params = serde_json::Map::new();
        params.insert("name".into(), Value::String(name));
        params.insert("scope".into(), Value::String(scope.as_str().into()));
        params.insert(
            "allowed_providers".into(),
            Value::Array(allowed_providers.into_iter().map(Value::String).collect()),
        );
        params.insert("destination".into(), Value::String(destination));
        params.insert(
            "command".into(),
            Value::Array(command.into_iter().map(Value::String).collect()),
        );
        params.insert(
            "fields".into(),
            Value::Array(vec![Value::Object(field_spec)]),
        );
        params.insert("values".into(), Value::Object(values));
        params.insert("policy".into(), Value::String(policy.as_str().into()));
        if let Some(pid) = project_id {
            params.insert("project_id".into(), Value::String(pid));
        }
        self.call(Request::VaultMutate, "vault.create", Value::Object(params));
    }

    pub fn set_vault_policy(&mut self, id: String, policy: VaultPolicy) {
        if !self.connected || !self.ui_privileged {
            self.vault_error = Some(
                tr!(
                    "Canal privado da UI indisponível.",
                    "UI private channel unavailable."
                )
                .into(),
            );
            return;
        }
        self.call(
            Request::VaultMutate,
            "vault.update_policy",
            json!({ "id": id, "policy": policy.as_str() }),
        );
    }

    pub fn revoke_vault_entry(&mut self, id: String) {
        if !self.connected || !self.ui_privileged {
            self.vault_error = Some(
                tr!(
                    "Canal privado da UI indisponível.",
                    "UI private channel unavailable."
                )
                .into(),
            );
            return;
        }
        self.call(Request::VaultMutate, "vault.revoke", json!({ "id": id }));
    }

    pub fn delete_vault_entry(&mut self, id: String) {
        if !self.connected || !self.ui_privileged {
            self.vault_error = Some(
                tr!(
                    "Canal privado da UI indisponível.",
                    "UI private channel unavailable."
                )
                .into(),
            );
            return;
        }
        self.call(Request::VaultMutate, "vault.delete", json!({ "id": id }));
    }

    pub fn has_vault_token(&self, request_id: &str) -> bool {
        self.vault_tokens.contains_key(request_id)
    }

    pub fn resolve_vault_approval(&mut self, request_id: &str, approved: bool) {
        if !self.connected || !self.ui_privileged {
            self.vault_error = Some(
                tr!(
                    "Canal privado da UI indisponível.",
                    "UI private channel unavailable."
                )
                .into(),
            );
            return;
        }
        let Some(mut token) = self.vault_tokens.remove(request_id) else {
            return;
        };
        for list in self.pending_vault_approvals.values_mut() {
            list.retain(|r| r.request_id != request_id);
        }
        self.pending_vault_approvals.retain(|_, v| !v.is_empty());
        let mut map = serde_json::Map::new();
        map.insert("request_id".into(), Value::String(request_id.to_owned()));
        map.insert(
            "auth_token".into(),
            Value::String(std::mem::take(&mut token)),
        );
        map.insert("approved".into(), Value::Bool(approved));
        self.call(
            Request::VaultMutate,
            "vault.resolve_approval",
            Value::Object(map),
        );
    }
}
