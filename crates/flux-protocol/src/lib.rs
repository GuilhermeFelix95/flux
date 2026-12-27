//! Contratos compartilhados entre daemon, app, CLI e plugins.

mod agent;
mod frame;
mod official;
mod paths;
mod plugin;
pub mod screen;
mod terminal;
mod workspace;

pub use agent::{
    ChatAttachment, ChatCommand, ConfigChoice, ConfigOption, MAX_CHAT_ATTACHMENT_BYTES,
    MAX_CHAT_ATTACHMENTS, OrchestratorPlanner, OrchestratorRole, OrchestratorSpec, Provider,
    ProviderUsage, QuestionAnswer, QuestionRequest, QuestionResponse, QuestionSpec, SubagentInfo,
    SubagentStatus, Thread, UsageWindow,
};
pub use frame::{MAX_FRAME, read_frame, write_frame};
pub use official::{OfficialPlugin, browser_mention};
pub use paths::{runtime_dir, socket_path};
pub use plugin::{
    KeybindingConflict, PluginBlockInstance, PluginBlockSpec, PluginCommandSpec, PluginInfo,
    PluginKeybindingSpec, PluginNotification, PluginSlotInfo, PluginSlotSpec, PluginState,
    PluginStatusItem, PluginStatusItemSpec, PluginTheme, SlotKind,
};
pub use screen::{Frame, Run};
pub use terminal::{AgentState, CreateTerminal, Snapshot, TerminalInfo};
pub use workspace::{
    Checkpoint, Diff, FileChange, FileContent, Project, Workspace, WorkspaceStatus,
};

/// Versão do protocolo IPC validada em `daemon.hello`.
pub const PROTOCOL_VERSION: &str = "1.0";
