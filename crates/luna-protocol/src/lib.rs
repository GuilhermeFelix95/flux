//! Contratos compartilhados entre daemon, app, CLI e plugins.

mod frame;
mod paths;
mod terminal;

pub use frame::{MAX_FRAME, read_frame, write_frame};
pub use paths::{runtime_dir, socket_path};
pub use terminal::{AgentState, CreateTerminal, Snapshot, TerminalInfo};

/// Versão do protocolo IPC validada em `daemon.hello`.
pub const PROTOCOL_VERSION: &str = "1.0";
