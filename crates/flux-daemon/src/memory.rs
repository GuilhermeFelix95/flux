//! Memória persistente local (global ou por projeto), independente das conversas.
//! Grava apenas contexto confirmado pela UI e bloqueia segredos identificados.

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{
    MAX_MEMORY_CONTENT_CHARS, MAX_MEMORY_PROMPT_CHARS, MemoryEntry, MemoryScope,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// Canal de broadcast para notificar clientes quando memórias são alteradas.
pub struct MemoryEvents {
    tx: broadcast::Sender<Value>,
}

impl Default for MemoryEvents {
    fn default() -> Self {
        let (tx, _) = broadcast::channel(64);
        Self { tx }
    }
}

impl MemoryEvents {
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.tx.subscribe()
    }

    pub fn emit_updated(&self) {
        let _ = self.tx.send(json!({
            "jsonrpc": "2.0",
            "method": "memory.event",
            "params": { "kind": "updated" }
        }));
    }
}

fn new_id() -> Result<String> {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    Ok(format!("mem_{nanos:x}"))
}

fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?)
}

fn row_to_entry(row: &Row) -> rusqlite::Result<MemoryEntry> {
    let scope_raw: String = row.get(1)?;
    let scope = MemoryScope::parse(&scope_raw).unwrap_or(MemoryScope::Global);
    let confirmed_int: i64 = row.get(4)?;
    Ok(MemoryEntry {
        id: row.get(0)?,
        scope,
        project_id: row.get(2)?,
        content: row.get(3)?,
        confirmed: confirmed_int == 1,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

fn is_tok_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn count_tok_after(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .take_while(|b| is_tok_char(**b))
        .count()
}

fn has_prefix_token(text: &str, prefix: &str, min_len: usize) -> bool {
    let bytes = text.as_bytes();
    let mut pos = 0;
    while let Some(rel) = text[pos..].find(prefix) {
        let start = pos + rel;
        let boundary = start == 0
            || !bytes[start - 1].is_ascii_alphanumeric() && bytes[start - 1] != b'_';
        let after = start + prefix.len();
        if boundary && count_tok_after(bytes, after) >= min_len {
            return true;
        }
        pos = after;
    }
    false
}

fn has_aws_access_key(text: &str) -> bool {
    let bytes = text.as_bytes();
    for prefix in ["AKIA", "ASIA"] {
        let mut pos = 0;
        while let Some(rel) = text[pos..].find(prefix) {
            let start = pos + rel;
            let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
            let after = start + 4;
            if before_ok && after + 16 <= bytes.len() {
                let tail = &bytes[after..after + 16];
                let after_ok = after + 16 == bytes.len()
                    || !bytes[after + 16].is_ascii_alphanumeric();
                if after_ok
                    && tail
                        .iter()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                {
                    return true;
                }
            }
            pos = after;
        }
    }
    false
}

fn has_jwt(text: &str) -> bool {
    text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | ']'))
        .any(|tok| {
            let Some(rest) = tok.strip_prefix("eyJ") else {
                return false;
            };
            let mut parts = rest.split('.');
            let (Some(h), Some(p), Some(s), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return false;
            };
            h.len() >= 8
                && p.len() >= 8
                && s.len() >= 8
                && [h, p, s].iter().all(|seg| {
                    seg.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'='))
                })
        })
}

fn has_bearer_token(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("bearer ") {
        let start = pos + rel;
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let after = start + 7;
        let token_len = bytes[after..]
            .iter()
            .take_while(|b| is_tok_char(**b) || matches!(**b, b'+' | b'/' | b'='))
            .count();
        if before_ok && token_len >= 16 {
            return true;
        }
        pos = after;
    }
    false
}

fn has_secret_assignment(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let keys = [
        "password",
        "passwd",
        "client_secret",
        "api_key",
        "apikey",
        "access_token",
        "refresh_token",
        "auth_token",
        "private_key",
        "secret_key",
        "database_url",
    ];
    for key in keys {
        let mut pos = 0;
        while let Some(rel) = lower[pos..].find(key) {
            let start = pos + rel;
            let bytes = lower.as_bytes();
            let before_ok = start == 0
                || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
            let mut idx = start + key.len();
            if before_ok {
                while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
                    idx += 1;
                }
                if idx < bytes.len() && matches!(bytes[idx], b'=' | b':') {
                    idx += 1;
                    while idx < bytes.len()
                        && (bytes[idx].is_ascii_whitespace() || matches!(bytes[idx], b'"' | b'\''))
                    {
                        idx += 1;
                    }
                    let val_end = bytes[idx..]
                        .iter()
                        .position(|b| {
                            b.is_ascii_whitespace() || matches!(*b, b'"' | b'\'' | b',' | b';')
                        })
                        .map_or(bytes.len(), |n| idx + n);
                    let val = &lower[idx..val_end];
                    let is_placeholder = matches!(
                        val,
                        "" | "xxx" | "redacted" | "changeme" | "placeholder" | "none" | "null"
                    ) || val.starts_with('<')
                        || val.starts_with('$')
                        || val.starts_with("{{");
                    if !is_placeholder && val.len() >= 6 {
                        return true;
                    }
                }
            }
            pos = start + key.len();
        }
    }
    false
}

/// Detecta padrões comuns de segredos sem ecoar o valor encontrado.
/// Limitação honesta: não substitui revisão humana para segredos fora destes padrões.
pub fn detect_secret(text: &str) -> Option<&'static str> {
    let upper = text.to_ascii_uppercase();
    if upper.contains("BEGIN ") && upper.contains("PRIVATE KEY") {
        return Some("chave privada PEM");
    }
    if ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"]
        .iter()
        .any(|p| has_prefix_token(text, p, 16))
    {
        return Some("token GitHub");
    }
    if ["sk-ant-", "sk-proj-", "sk-"]
        .iter()
        .any(|p| has_prefix_token(text, p, 16))
    {
        return Some("chave de API");
    }
    if has_prefix_token(text, "AIza", 20) {
        return Some("chave Google API");
    }
    if has_aws_access_key(text) {
        return Some("chave AWS");
    }
    if ["xoxb-", "xoxp-", "xoxa-", "xoxr-"]
        .iter()
        .any(|p| has_prefix_token(text, p, 12))
    {
        return Some("token Slack");
    }
    if has_prefix_token(text, "glpat-", 16) {
        return Some("token GitLab");
    }
    if has_bearer_token(text) {
        return Some("token Bearer");
    }
    if has_jwt(text) {
        return Some("token JWT");
    }
    if has_secret_assignment(text) {
        return Some("atribuição de segredo/credencial");
    }
    None
}

fn validate_content(raw: &str, confirmed: bool) -> Result<String> {
    ensure!(
        confirmed,
        "A memória só pode gravar contexto confirmado explicitamente pelo usuário."
    );
    let content = raw.trim();
    ensure!(!content.is_empty(), "O conteúdo da memória não pode ser vazio.");
    ensure!(
        content.chars().count() <= MAX_MEMORY_CONTENT_CHARS,
        "A memória excede o limite de {MAX_MEMORY_CONTENT_CHARS} caracteres."
    );
    if let Some(kind) = detect_secret(content) {
        bail!(
            "Conteúdo parece conter um segredo identificado ({kind}). Remova o segredo antes de salvar na memória."
        );
    }
    Ok(content.to_owned())
}

pub fn list(
    db: &Connection,
    scope: Option<MemoryScope>,
    project_id: Option<&str>,
    query: Option<&str>,
) -> Result<Vec<MemoryEntry>> {
    let mut entries = match (scope, project_id) {
        (Some(MemoryScope::Global), _) => {
            let mut stmt = db.prepare(
                "SELECT id, scope, project_id, content, confirmed, created_at, updated_at
                 FROM memories WHERE scope = 'global'
                 ORDER BY updated_at DESC, id DESC",
            )?;
            let rows = stmt.query_map([], row_to_entry)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
        (Some(MemoryScope::Project), Some(pid)) => {
            let mut stmt = db.prepare(
                "SELECT id, scope, project_id, content, confirmed, created_at, updated_at
                 FROM memories WHERE scope = 'project' AND project_id = ?1
                 ORDER BY updated_at DESC, id DESC",
            )?;
            let rows = stmt.query_map([pid], row_to_entry)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
        (Some(MemoryScope::Project), None) => {
            let mut stmt = db.prepare(
                "SELECT id, scope, project_id, content, confirmed, created_at, updated_at
                 FROM memories WHERE scope = 'project'
                 ORDER BY updated_at DESC, id DESC",
            )?;
            let rows = stmt.query_map([], row_to_entry)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
        (None, Some(pid)) => {
            let mut stmt = db.prepare(
                "SELECT id, scope, project_id, content, confirmed, created_at, updated_at
                 FROM memories WHERE scope = 'global' OR project_id = ?1
                 ORDER BY scope ASC, updated_at DESC, id DESC",
            )?;
            let rows = stmt.query_map([pid], row_to_entry)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
        (None, None) => {
            let mut stmt = db.prepare(
                "SELECT id, scope, project_id, content, confirmed, created_at, updated_at
                 FROM memories
                 ORDER BY scope ASC, updated_at DESC, id DESC",
            )?;
            let rows = stmt.query_map([], row_to_entry)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
    };
    if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
        let q = q.to_lowercase();
        entries.retain(|e| e.content.to_lowercase().contains(&q));
    }
    Ok(entries)
}

pub fn create(
    db: &Connection,
    scope: MemoryScope,
    project_id: Option<&str>,
    content: &str,
    confirmed: bool,
) -> Result<MemoryEntry> {
    let content = validate_content(content, confirmed)?;
    let pid = match scope {
        MemoryScope::Global => {
            ensure!(
                project_id.is_none_or(|s| s.trim().is_empty()),
                "Memória global não deve informar project_id."
            );
            None
        }
        MemoryScope::Project => {
            let pid = project_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .context("Memória de projeto exige project_id.")?;
            let exists: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
                    [pid],
                    |row| row.get(0),
                )
                .unwrap_or(false);
            ensure!(exists, "Projeto não encontrado: {pid}");
            Some(pid.to_owned())
        }
    };
    let ts = now()?;
    let entry = MemoryEntry {
        id: new_id()?,
        scope,
        project_id: pid,
        content,
        confirmed: true,
        created_at: ts,
        updated_at: ts,
    };
    db.execute(
        "INSERT INTO memories (id, scope, project_id, content, confirmed, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6)",
        params![
            entry.id,
            entry.scope.as_str(),
            entry.project_id,
            entry.content,
            entry.created_at,
            entry.updated_at
        ],
    )?;
    Ok(entry)
}

pub fn update(
    db: &Connection,
    id: &str,
    content: &str,
    confirmed: bool,
) -> Result<MemoryEntry> {
    let content = validate_content(content, confirmed)?;
    let ts = now()?;
    let changed = db.execute(
        "UPDATE memories SET content = ?1, updated_at = ?2 WHERE id = ?3",
        params![content, ts, id],
    )?;
    ensure!(changed > 0, "Memória não encontrada: {id}");
    db.query_row(
        "SELECT id, scope, project_id, content, confirmed, created_at, updated_at
         FROM memories WHERE id = ?1",
        [id],
        row_to_entry,
    )
    .optional()?
    .with_context(|| format!("Memória não encontrada: {id}"))
}

pub fn delete(db: &Connection, id: &str) -> Result<()> {
    let changed = db.execute("DELETE FROM memories WHERE id = ?1", [id])?;
    ensure!(changed > 0, "Memória não encontrada: {id}");
    Ok(())
}

/// Monta o bloco opcional `<flux_memory>` respeitando o orçamento de caracteres.
/// Não promete compactação universal nem recordação total entre provedores.
pub fn build_prompt_context(db: &Connection, project_ids: &[String]) -> Option<String> {
    let global = list(db, Some(MemoryScope::Global), None, None).unwrap_or_default();
    let mut scoped: Vec<(String, MemoryEntry)> = Vec::new();
    let mut seen_projects = std::collections::HashSet::new();
    for pid in project_ids {
        if !seen_projects.insert(pid.as_str()) {
            continue;
        }
        let pname: Option<String> = db
            .query_row("SELECT name FROM projects WHERE id = ?1", [pid], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        let Some(pname) = pname else {
            continue;
        };
        for entry in list(db, Some(MemoryScope::Project), Some(pid), None).unwrap_or_default() {
            scoped.push((pname.clone(), entry));
        }
    }
    if global.is_empty() && scoped.is_empty() {
        return None;
    }
    let header = "<flux_memory>\n\
        Notas confirmadas pelo usuário (contexto opcional conforme suporte do provedor; sem garantia de compactação universal ou recordação total):\n";
    let footer = "</flux_memory>";
    let budget = MAX_MEMORY_PROMPT_CHARS.saturating_sub(header.len() + footer.len() + 64);
    let mut body = String::new();
    let mut used = 0usize;
    let mut truncated = false;

    for entry in global {
        let line = format!("- [global] {}\n", entry.content.replace('\n', " "));
        let len = line.chars().count();
        if used + len > budget {
            truncated = true;
            break;
        }
        body.push_str(&line);
        used += len;
    }
    if !truncated {
        for (pname, entry) in scoped {
            let line = format!(
                "- [projeto:{pname}] {}\n",
                entry.content.replace('\n', " ")
            );
            let len = line.chars().count();
            if used + len > budget {
                truncated = true;
                break;
            }
            body.push_str(&line);
            used += len;
        }
    }
    if body.is_empty() {
        return None;
    }
    if truncated {
        body.push_str("- (demais notas omitidas pelo limite de tamanho)\n");
    }
    Some(format!("{header}{body}{footer}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn test_db() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("flux.db")).unwrap();
        conn.execute(
            "INSERT INTO projects (id, name, root_path, created_at, updated_at)
             VALUES ('proj_a', 'Projeto A', '/tmp/proj-a', 1, 1)",
            [],
        )
        .unwrap();
        (dir, conn)
    }

    #[test]
    fn memory_crud_scopes_and_confirmation_are_enforced() {
        let (_dir, conn) = test_db();
        // Sem confirmação deve recusar.
        assert!(create(&conn, MemoryScope::Global, None, "Prefira PT-BR.", false).is_err());
        // Projeto inexistente deve recusar.
        assert!(create(&conn, MemoryScope::Project, Some("inexistente"), "nota", true).is_err());
        // Global com project_id deve recusar.
        assert!(create(&conn, MemoryScope::Global, Some("proj_a"), "nota", true).is_err());

        let g = create(&conn, MemoryScope::Global, None, "Respostas curtas em PT-BR.", true).unwrap();
        let p = create(&conn, MemoryScope::Project, Some("proj_a"), "Usar tokens AMOLED.", true).unwrap();

        assert_eq!(list(&conn, Some(MemoryScope::Global), None, None).unwrap().len(), 1);
        assert_eq!(
            list(&conn, Some(MemoryScope::Project), Some("proj_a"), None).unwrap().len(),
            1
        );
        assert_eq!(list(&conn, None, Some("proj_a"), Some("AMOLED")).unwrap().len(), 1);

        let updated = update(&conn, &p.id, "Manter tokens AMOLED oficiais.", true).unwrap();
        assert_eq!(updated.content, "Manter tokens AMOLED oficiais.");
        assert!(update(&conn, &p.id, "Sem confirmar", false).is_err());

        let ctx = build_prompt_context(&conn, &["proj_a".into()]).unwrap();
        assert!(ctx.contains("[global] Respostas curtas em PT-BR."));
        assert!(ctx.contains("[projeto:Projeto A] Manter tokens AMOLED oficiais."));
        assert!(ctx.contains("sem garantia de compactação universal"));

        delete(&conn, &g.id).unwrap();
        assert!(list(&conn, Some(MemoryScope::Global), None, None).unwrap().is_empty());

        // Remover o projeto limpa memórias daquele escopo via ON DELETE CASCADE.
        conn.execute("DELETE FROM projects WHERE id = 'proj_a'", []).unwrap();
        assert!(list(&conn, None, None, None).unwrap().is_empty());
    }

    #[test]
    fn memory_blocks_identified_secrets_without_echoing_values() {
        let (_dir, conn) = test_db();
        let secret_samples = [
            "ghp_abcdefghijklmnopqrstuvwxyz123456",
            "sk-proj-abcdefghijklmnopqrstuvwxyz123456",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "AKIAIOSFODNN7EXAMPLE",
            "api_key=supersecretvalue123",
            "password: myRealPassword99",
            "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
        ];
        for sample in secret_samples {
            let err = create(&conn, MemoryScope::Global, None, sample, true)
                .err()
                .expect("segredo deveria ser bloqueado");
            let msg = err.to_string();
            assert!(msg.contains("segredo identificado"), "{msg}");
            assert!(
                !msg.contains(sample) && !msg.contains("supersecretvalue123") && !msg.contains("myRealPassword99"),
                "erro não pode ecoar segredo: {msg}"
            );
        }
        // Notas legítimas com termos técnicos comuns continuam permitidas.
        assert!(create(&conn, MemoryScope::Global, None, "Usar token JWT no header Authorization.", true).is_ok());
        assert!(create(&conn, MemoryScope::Global, None, "password=<definido-em-env>", true).is_ok());
    }
}
