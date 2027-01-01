//! Contratos compartilhados entre daemon, app, CLI e plugins.

mod agent;
mod attention;
mod frame;
pub mod github;
pub mod i18n;
pub mod ipc;
mod memory;
mod official;
pub mod os;
mod paths;
mod plugin;
mod plugin_check;
mod plugin_mentions;
mod project_mentions;
pub mod screen;
mod terminal;
mod tools;
mod vault;
mod workspace;

pub use agent::{
    CREDENTIAL_TTL_SECS, ChatAttachment, ChatCommand, ConfigChoice, ConfigOption,
    CredentialFieldSpec, CredentialRequest, CredentialResponse, CredentialStatus, FollowupTask,
    MAX_CHAT_ATTACHMENT_BYTES, MAX_CHAT_ATTACHMENTS, MAX_CREDENTIAL_FIELDS,
    MAX_CREDENTIAL_VALUE_BYTES, OrchestratorPlanner, OrchestratorRole, OrchestratorSpec, Provider,
    ProviderUsage, QuestionAnswer, QuestionRequest, QuestionResponse, QuestionSpec, QueuedPrompt,
    SubagentInfo, SubagentStatus, Thread, UsageWindow, WorktreeApprovalRequest,
    validate_credential_request_spec,
};
pub use attention::{AttentionItem, AttentionKind, attention_message};
pub use frame::{MAX_FRAME, read_frame, write_frame};
pub use github::*;
pub use memory::{MAX_MEMORY_CONTENT_CHARS, MAX_MEMORY_PROMPT_CHARS, MemoryEntry, MemoryScope};
pub use official::{
    BrowserBookmark, BrowserData, BrowserImport, BrowserSource, OfficialPlugin, SavedLogin,
    browser_mention, computer_mention, neo_mention,
};
pub use paths::{runtime_dir, socket_path};
pub use plugin::{
    KeybindingConflict, PluginBlockInstance, PluginBlockSpec, PluginCommandSpec, PluginInfo,
    PluginKeybindingSpec, PluginNotification, PluginSlotInfo, PluginSlotSpec, PluginState,
    PluginStatusItem, PluginStatusItemSpec, PluginTheme, SlotKind,
};
pub use plugin_check::{
    MAX_PLUGIN_LIST_ITEMS, MAX_PLUGIN_NODES, PLUGIN_NODE_TYPES, PluginReport, check_manifest,
    check_theme_contrast, check_ui_tree,
};
pub use plugin_mentions::{
    PluginMention, encode_plugin_mention, expand_plugin_mentions, label_plugin_mentions,
    plugin_mentions,
};
pub use project_mentions::{
    ProjectMention, encode_project_mention, expand_project_mentions_with, label_project_mentions,
    label_project_mentions_with, project_mentions,
};
pub use screen::{Frame, Run};
pub use terminal::{AgentState, CreateTerminal, Snapshot, TerminalInfo};
pub use tools::AgentTool;
pub use vault::{
    MAX_PENDING_VAULT_APPROVALS, MAX_PENDING_VAULT_PER_THREAD, MAX_VAULT_AUDIT_LIMIT,
    MAX_VAULT_PURPOSE_CHARS, VAULT_EXEC_TIMEOUT_SECS, VAULT_EXECUTION_ENABLED,
    VaultApprovalRequest, VaultAuditEntry, VaultBackendState, VaultBackendStatus, VaultEntry,
    VaultPolicy, VaultUseResponse, VaultUseStatus, is_blocked_vault_basename,
    validate_vault_entry_spec, validate_vault_id, validate_vault_program,
};
pub use workspace::{
    AgentPlace, Checkpoint, Diff, FileChange, FileContent, FileWriteRequest, FileWriteResult,
    GhProblem, GitAction, GitCheck, GitCheckState, GitFlow, Identity, MAX_EDITOR_FILE_BYTES,
    Project, PullRequest, Workspace, WorkspaceStatus,
};

/// Versão do protocolo IPC validada em `daemon.hello`.
pub const PROTOCOL_VERSION: &str = "1.0";

mod bot_work;
pub use bot_work::*;
