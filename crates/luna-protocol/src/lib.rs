//! Contratos compartilhados entre daemon, app, CLI e plugins. Sem I/O.

/// Versão do protocolo IPC validada em `daemon.hello`.
pub const PROTOCOL_VERSION: &str = "1.0";
