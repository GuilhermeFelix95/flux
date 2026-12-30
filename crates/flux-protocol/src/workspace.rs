use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub root_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub branch: Option<String>,
    pub path: String,
    pub is_worktree: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub turn: u32,
    pub commit: String,
    /// Segundos desde 1970.
    pub created_at: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Diff {
    pub patch: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    /// `M`, `A`, `D`, `R`, `?`.
    pub status: String,
    /// Já commitado, mas em nenhum remoto.
    #[serde(default)]
    pub unpushed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceStatus {
    pub branch: Option<String>,
    pub changes: Vec<FileChange>,
    #[serde(default)]
    pub unpushed_commits: usize,
}

fn default_true() -> bool {
    true
}

/// Limite máximo de leitura/edição de arquivo no editor do painel direito (512 KiB).
pub const MAX_EDITOR_FILE_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileContent {
    pub path: String,
    pub content: String,
    pub truncated: bool,
    pub binary: bool,
    /// `false` quando os bytes lidos contêm UTF-8 inválido; edição fica bloqueada.
    #[serde(default = "default_true")]
    pub utf8_valid: bool,
    /// SHA-256 em hex do conteúdo lido (usado para detectar conflito ao salvar).
    /// `None` quando o arquivo não é editável (binário, > 512 KiB, UTF-8 inválido ou somente leitura/metadados especiais).
    #[serde(default)]
    pub version: Option<String>,
    /// Motivo pelo qual a edição foi bloqueada no daemon (ex.: somente leitura, hardlink, bits especiais).
    #[serde(default)]
    pub readonly_reason: Option<String>,
}

impl FileContent {
    pub fn is_editable(&self) -> bool {
        !self.binary
            && !self.truncated
            && self.utf8_valid
            && self.readonly_reason.is_none()
            && self.version.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileWriteRequest {
    pub workspace_id: String,
    pub path: String,
    pub content: String,
    /// Versão (SHA-256 hex) esperada no disco; obrigatória quando `create_new` é `false`.
    #[serde(default)]
    pub expected_version: Option<String>,
    /// Quando `true`, cria exclusivamente um novo arquivo (falha se já existir ou for symlink).
    #[serde(default)]
    pub create_new: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FileWriteResult {
    Saved {
        path: String,
        version: String,
    },
    Conflict {
        path: String,
        reason: String,
        #[serde(default)]
        actual_version: Option<String>,
        #[serde(default)]
        disk_content: Option<String>,
        #[serde(default)]
        disk_truncated: bool,
        #[serde(default)]
        disk_binary: bool,
        #[serde(default = "default_true")]
        disk_utf8_valid: bool,
    },
}
