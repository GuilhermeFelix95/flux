//! Arquivos abertos, rascunhos e conflitos.

use super::*;

impl Store {
    pub(super) fn alloc_file_seq(&mut self) -> u64 {
        self.next_file_seq = self.next_file_seq.wrapping_add(1);
        self.next_file_seq
    }

    pub fn workspace_has_drafts(&self, ws_id: &str) -> bool {
        self.file_drafts.keys().any(|(ws, _)| ws == ws_id)
    }

    pub fn open_file(&mut self, path: String) {
        self.browsing_files = false;
        let Some(ws) = self.focused_workspace() else {
            return;
        };
        self.selected_files.insert(ws.clone(), path.clone());
        self.ws_file_error = None;
        if self.ws_file_ws.as_deref() != Some(ws.as_str())
            || self.ws_file.as_ref().map(|f| f.path.as_str()) != Some(path.as_str())
        {
            self.ws_file = None;
            self.ws_file_ws = Some(ws.clone());
        }
        let seq = self.alloc_file_seq();
        self.call(
            Request::WsFile(ws.clone(), path.clone(), seq),
            "workspace.file_read",
            json!({"workspace_id": ws, "path": path}),
        );
    }

    pub fn active_file_key(&self) -> Option<(String, String)> {
        let ws = self.focused_workspace()?;
        let path = self.selected_files.get(&ws)?.clone();
        Some((ws, path))
    }

    /// `true` somente quando o arquivo selecionado monta o `Editor` editável (não readonly/binário/truncado/UTF-8 inválido).
    pub fn has_editable_file(&self) -> bool {
        let Some((ws, path)) = self.active_file_key() else {
            return false;
        };
        self.draft_for(&ws, &path).is_some()
            || (self.ws_file_ws.as_deref() == Some(ws.as_str())
                && self
                    .ws_file
                    .as_ref()
                    .is_some_and(|fc| fc.path == path && fc.is_editable()))
    }

    pub fn draft_for(&self, ws: &str, path: &str) -> Option<&FileDraft> {
        self.file_drafts.get(&(ws.to_owned(), path.to_owned()))
    }

    pub fn active_draft(&self) -> Option<&FileDraft> {
        let (ws, path) = self.active_file_key()?;
        self.file_drafts.get(&(ws, path))
    }

    pub fn has_unsaved_drafts(&self) -> bool {
        !self.file_drafts.is_empty()
    }

    pub fn unsaved_drafts(&self) -> Vec<&FileDraft> {
        let mut list: Vec<&FileDraft> = self.file_drafts.values().collect();
        list.sort_by(|a, b| {
            a.workspace_id
                .cmp(&b.workspace_id)
                .then(a.path.cmp(&b.path))
        });
        list
    }

    /// Rascunhos cujo workspace não está mais presente em `self.workspaces`
    /// (por exemplo, após remoção externa). Mantidos em memória para recuperação/exportação.
    pub fn orphaned_drafts(&self) -> Vec<&FileDraft> {
        let mut list: Vec<&FileDraft> = self
            .file_drafts
            .values()
            .filter(|d| !self.workspaces.iter().any(|w| w.id == d.workspace_id))
            .collect();
        list.sort_by(|a, b| {
            a.workspace_id
                .cmp(&b.workspace_id)
                .then(a.path.cmp(&b.path))
        });
        list
    }

    /// Encerra o daemon atual para que o loop de reconexão (`Link`) suba um novo
    /// `flux-daemon` com canal privado `--ui-fd`, preservando todos os rascunhos em memória.
    pub fn restart_daemon_for_ui_auth(&mut self) {
        if !self.connected {
            return;
        }
        self.call(Request::Other, "daemon.shutdown", json!({}));
    }

    pub fn update_draft(&mut self, ws: &str, path: &str, new_text: String) {
        let key = (ws.to_owned(), path.to_owned());
        if let Some(draft) = self.file_drafts.get_mut(&key) {
            if draft.content == new_text {
                return;
            }
            draft.content = new_text;
            draft.error = None;
            if draft.status == DraftStatus::Unsaved
                && !draft.saving
                && draft.content == draft.base_content
            {
                self.file_drafts.remove(&key);
            }
            return;
        }
        let Some(fc) = self.ws_file.as_ref() else {
            return;
        };
        if self.ws_file_ws.as_deref() != Some(ws)
            || fc.path != path
            || !fc.is_editable()
            || new_text == fc.content
        {
            return;
        }
        let Some(base_version) = fc.version.clone() else {
            return;
        };
        self.file_drafts.insert(
            key,
            FileDraft {
                workspace_id: ws.to_owned(),
                path: path.to_owned(),
                base_version,
                base_content: fc.content.clone(),
                content: new_text,
                status: DraftStatus::Unsaved,
                conflict: None,
                error: None,
                saving: false,
                save_id: None,
                save_content: None,
                show_diff: true,
                save_as_open: false,
                save_as_error: None,
            },
        );
    }

    pub fn discard_draft(&mut self, ws: &str, path: &str) {
        let removed = self.file_drafts.remove(&(ws.to_owned(), path.to_owned()));
        // Ao descartar offline (ou com `ws_file` ausente/desatualizado), restaura `base_content`.
        if let Some(draft) = removed
            && self.selected_files.get(ws).map(String::as_str) == Some(path)
            && self.focused_workspace().as_deref() == Some(ws)
        {
            self.ws_file = Some(Arc::new(FileContent {
                path: draft.path,
                content: draft.base_content,
                truncated: false,
                binary: false,
                utf8_valid: true,
                version: Some(draft.base_version),
                readonly_reason: None,
            }));
            self.ws_file_ws = Some(ws.to_owned());
        }
        self.ws_file_error = None;
    }

    pub fn reload_file(&mut self, ws: &str, path: &str) {
        self.file_drafts.remove(&(ws.to_owned(), path.to_owned()));
        self.selected_files.insert(ws.to_owned(), path.to_owned());
        self.ws_file_error = None;
        let seq = self.alloc_file_seq();
        self.call(
            Request::WsFile(ws.to_owned(), path.to_owned(), seq),
            "workspace.file_read",
            json!({"workspace_id": ws, "path": path}),
        );
    }

    pub fn toggle_conflict_diff(&mut self, ws: &str, path: &str) {
        if let Some(draft) = self.file_drafts.get_mut(&(ws.to_owned(), path.to_owned())) {
            draft.show_diff = !draft.show_diff;
        }
    }

    pub fn set_save_as_open(&mut self, ws: &str, path: &str, open: bool) {
        if let Some(draft) = self.file_drafts.get_mut(&(ws.to_owned(), path.to_owned())) {
            draft.save_as_open = open;
            if open {
                draft.save_as_error = None;
            }
        }
    }

    pub fn save_draft(&mut self, ws: &str, path: &str) -> Option<u64> {
        let key = (ws.to_owned(), path.to_owned());
        let ws_exists = self.workspaces.iter().any(|w| w.id == ws);
        let (content, expected_version) = {
            let draft = self.file_drafts.get_mut(&key)?;
            if draft.status != DraftStatus::Unsaved || draft.saving {
                return None;
            }
            if !ws_exists {
                draft.error = Some(
                    tr!(
                        "Workspace removido — copie ou exporte o rascunho.",
                        "Workspace removed — copy or export the draft."
                    )
                    .into(),
                );
                return None;
            }
            if !self.connected {
                draft.error = Some(
                    tr!(
                        "Sem conexão com o daemon; rascunho preservado em memória.",
                        "No connection to the daemon; draft preserved in memory."
                    )
                    .into(),
                );
                return None;
            }
            if !self.ui_privileged {
                draft.error = Some(
                    tr!(
                        "Escrita disponível apenas no canal privado da interface.",
                        "Writing is only available on the UI private channel."
                    )
                    .into(),
                );
                return None;
            }
            if draft.content.len() > MAX_EDITOR_FILE_BYTES {
                draft.error = Some(
                    tr!(
                        "Conteúdo excede o limite de 512 KiB.",
                        "Content exceeds the 512 KiB limit."
                    )
                    .into(),
                );
                return None;
            }
            if draft.content.as_bytes().contains(&0) {
                draft.error = Some(
                    tr!(
                        "Conteúdo contém byte NUL (binário).",
                        "Content contains a NUL byte (binary)."
                    )
                    .into(),
                );
                return None;
            }
            self.next_save_id += 1;
            let save_id = self.next_save_id;
            draft.saving = true;
            draft.error = None;
            draft.save_id = Some(save_id);
            draft.save_content = Some(draft.content.clone());
            (draft.content.clone(), draft.base_version.clone())
        };
        let save_id = self.next_save_id;
        self.call(
            Request::WsFileWrite {
                ws: ws.to_owned(),
                orig_path: path.to_owned(),
                target_path: path.to_owned(),
                save_id,
                create_new: false,
            },
            "workspace.file_write",
            json!({
                "workspace_id": ws,
                "path": path,
                "content": content,
                "expected_version": expected_version,
                "create_new": false,
            }),
        );
        Some(save_id)
    }

    pub fn save_draft_as(&mut self, ws: &str, orig_path: &str, new_path: String) {
        let target = new_path.trim().to_owned();
        let key = (ws.to_owned(), orig_path.to_owned());
        let ws_exists = self.workspaces.iter().any(|w| w.id == ws);
        let content = {
            let Some(draft) = self.file_drafts.get_mut(&key) else {
                return;
            };
            if draft.saving {
                return;
            }
            if !ws_exists {
                draft.save_as_error = Some(
                    tr!(
                        "Workspace removido — copie ou exporte o rascunho.",
                        "Workspace removed — copy or export the draft."
                    )
                    .into(),
                );
                return;
            }
            if !self.connected {
                draft.save_as_error = Some(
                    tr!(
                        "Sem conexão com o daemon; rascunho preservado em memória.",
                        "No connection to the daemon; draft preserved in memory."
                    )
                    .into(),
                );
                return;
            }
            if !self.ui_privileged {
                draft.save_as_error = Some(
                    tr!(
                        "Escrita disponível apenas no canal privado da interface.",
                        "Writing is only available on the UI private channel."
                    )
                    .into(),
                );
                return;
            }
            if target.is_empty() {
                draft.save_as_error = Some(
                    tr!(
                        "Informe um caminho relativo válido.",
                        "Enter a valid relative path."
                    )
                    .into(),
                );
                return;
            }
            if draft.content.len() > MAX_EDITOR_FILE_BYTES {
                draft.save_as_error = Some(
                    tr!(
                        "Conteúdo excede o limite de 512 KiB.",
                        "Content exceeds the 512 KiB limit."
                    )
                    .into(),
                );
                return;
            }
            if draft.content.as_bytes().contains(&0) {
                draft.save_as_error = Some(
                    tr!(
                        "Conteúdo contém byte NUL (binário).",
                        "Content contains a NUL byte (binary)."
                    )
                    .into(),
                );
                return;
            }
            self.next_save_id += 1;
            draft.saving = true;
            draft.save_as_error = None;
            draft.save_id = Some(self.next_save_id);
            draft.save_content = Some(draft.content.clone());
            draft.content.clone()
        };
        let save_id = self.next_save_id;
        self.call(
            Request::WsFileWrite {
                ws: ws.to_owned(),
                orig_path: orig_path.to_owned(),
                target_path: target.clone(),
                save_id,
                create_new: true,
            },
            "workspace.file_write",
            json!({
                "workspace_id": ws,
                "path": target,
                "content": content,
                "create_new": true,
            }),
        );
    }

    pub(crate) fn apply_file_write_result(
        &mut self,
        ws: String,
        orig_path: String,
        target_path: String,
        save_id: u64,
        create_new: bool,
        outcome: FileWriteResult,
    ) {
        let key = (ws.clone(), orig_path.clone());
        match outcome {
            FileWriteResult::Saved { path, version } => {
                let mut saved_content = None;
                let mut unchanged_since_send = false;
                let mut remaining_after_save_as = None;
                if let Some(draft) = self.file_drafts.get_mut(&key)
                    && draft.save_id == Some(save_id)
                {
                    saved_content = draft.save_content.take();
                    draft.saving = false;
                    draft.save_id = None;
                    draft.error = None;
                    draft.save_as_error = None;
                    if let Some(ref saved) = saved_content {
                        unchanged_since_send = draft.content == *saved;
                        if create_new {
                            draft.save_as_open = false;
                            if !unchanged_since_send {
                                remaining_after_save_as =
                                    Some((draft.content.clone(), saved.clone()));
                            }
                        } else {
                            draft.base_version = version.clone();
                            draft.base_content = saved.clone();
                        }
                    }
                }
                if create_new {
                    let seq = self.alloc_file_seq();
                    self.last_write_seq.insert((ws.clone(), path.clone()), seq);
                    self.file_drafts.remove(&key);
                    if let Some((newer, base)) = remaining_after_save_as {
                        self.file_drafts.insert(
                            (ws.clone(), path.clone()),
                            FileDraft {
                                workspace_id: ws.clone(),
                                path: path.clone(),
                                base_version: version.clone(),
                                base_content: base,
                                content: newer,
                                status: DraftStatus::Unsaved,
                                conflict: None,
                                error: None,
                                saving: false,
                                save_id: None,
                                save_content: None,
                                show_diff: true,
                                save_as_open: false,
                                save_as_error: None,
                            },
                        );
                    }
                    self.selected_files.insert(ws.clone(), path.clone());
                    if let Some(content) = saved_content
                        && self.focused_workspace().as_deref() == Some(ws.as_str())
                    {
                        self.ws_file = Some(Arc::new(FileContent {
                            path: path.clone(),
                            content,
                            truncated: false,
                            binary: false,
                            utf8_valid: true,
                            version: Some(version.clone()),
                            readonly_reason: None,
                        }));
                        self.ws_file_ws = Some(ws.clone());
                        self.ws_file_error = None;
                    }
                    self.call(
                        Request::WsFiles,
                        "workspace.files",
                        json!({"workspace_id": ws}),
                    );
                    let _ = target_path;
                } else {
                    let seq = self.alloc_file_seq();
                    self.last_write_seq.insert(key.clone(), seq);
                    if unchanged_since_send {
                        self.file_drafts.remove(&key);
                    }
                    if let Some(content) = saved_content
                        && self.ws_file_ws.as_deref() == Some(ws.as_str())
                        && self.ws_file.as_ref().map(|f| f.path.as_str())
                            == Some(orig_path.as_str())
                    {
                        self.ws_file = Some(Arc::new(FileContent {
                            path,
                            content,
                            truncated: false,
                            binary: false,
                            utf8_valid: true,
                            version: Some(version),
                            readonly_reason: None,
                        }));
                    }
                    if self.closing_save_ids.remove(&save_id)
                        && self.close_pending
                        && self.closing_save_ids.is_empty()
                    {
                        self.close_pending = false;
                        if !self.has_unsaved_drafts() {
                            self.close_ready = true;
                        }
                    }
                }
                if self.focused_workspace().as_deref() == Some(ws.as_str()) {
                    self.call(
                        Request::WsStatus(ws.clone()),
                        "workspace.status",
                        json!({"workspace_id": ws}),
                    );
                }
            }
            FileWriteResult::Conflict {
                reason,
                actual_version,
                disk_content,
                disk_truncated,
                disk_binary,
                disk_utf8_valid,
                ..
            } => {
                if let Some(draft) = self.file_drafts.get_mut(&key) {
                    draft.saving = false;
                    draft.save_id = None;
                    draft.save_content = None;
                    draft.status = DraftStatus::Conflict;
                    draft.conflict = Some(FileConflict {
                        reason,
                        actual_version,
                        disk_content,
                        disk_truncated,
                        disk_binary,
                        disk_utf8_valid,
                    });
                    draft.show_diff = true;
                }
                if self.closing_save_ids.remove(&save_id) && self.close_pending {
                    self.close_pending = false;
                    self.closing_save_ids.clear();
                    self.close_focus_target = Some(key);
                }
            }
        }
    }

    pub fn begin_close_save(&mut self) -> bool {
        if self.file_drafts.is_empty() {
            self.close_ready = true;
            return true;
        }
        // Rascunhos de workspace removido nunca disparam `workspace.file_write`.
        if !self.orphaned_drafts().is_empty() {
            self.close_pending = false;
            self.close_focus_target = None;
            self.open_orphan_recovery = true;
            return false;
        }
        let ordered = self.unsaved_drafts();
        if let Some(conflict) = ordered.iter().find(|d| d.status == DraftStatus::Conflict) {
            self.close_focus_target = Some((conflict.workspace_id.clone(), conflict.path.clone()));
            self.close_pending = false;
            return false;
        }
        let entries: Vec<(String, String, Option<u64>)> = ordered
            .iter()
            .map(|d| {
                (
                    d.workspace_id.clone(),
                    d.path.clone(),
                    d.saving.then_some(d.save_id).flatten(),
                )
            })
            .collect();
        self.closing_save_ids.clear();
        let mut sync_error_target: Option<(String, String)> = None;
        for (ws, path, in_flight) in entries {
            if let Some(save_id) = in_flight {
                self.closing_save_ids.insert(save_id);
            } else if let Some(save_id) = self.save_draft(&ws, &path) {
                self.closing_save_ids.insert(save_id);
            } else if sync_error_target.is_none() {
                sync_error_target = Some((ws, path));
            }
        }
        if let Some(target) = sync_error_target {
            self.closing_save_ids.clear();
            self.close_pending = false;
            self.close_focus_target = Some(target);
            return false;
        }
        if self.closing_save_ids.is_empty() {
            if !self.has_unsaved_drafts() {
                self.close_ready = true;
                return true;
            }
            if let Some(first) = self.unsaved_drafts().first() {
                self.close_focus_target = Some((first.workspace_id.clone(), first.path.clone()));
            }
            self.close_pending = false;
            return false;
        }
        self.close_pending = true;
        false
    }

    pub fn discard_all_drafts_for_close(&mut self) {
        self.file_drafts.clear();
        self.closing_save_ids.clear();
        self.close_pending = false;
        self.close_focus_target = None;
        self.open_orphan_recovery = false;
        self.close_ready = true;
    }

    #[cfg(test)]
    pub(crate) fn take_sent_messages(&self) -> Vec<Value> {
        self.link.take_captured()
    }

    #[cfg(test)]
    pub(crate) fn last_sent_id(&self) -> u64 {
        self.next_id
    }

    #[cfg(test)]
    pub(crate) fn is_browser_watching(&self) -> bool {
        self.link.is_browser_watching()
    }

    #[cfg(test)]
    pub(crate) fn disconnect_for_test(&mut self, cx: &mut Context<Self>) {
        self.on_event(Event::Disconnected(None), cx);
    }
}
