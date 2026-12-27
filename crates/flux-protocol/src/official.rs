use serde::{Deserialize, Serialize};

/// Plugin oficial opcional, baixado sob demanda.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfficialPlugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    /// Falso quando não há pacote para este sistema.
    pub supported: bool,
    pub installed: bool,
    pub enabled: bool,
    /// Motor em uso: `chrome` ou `obscura`.
    pub engine: String,
    /// Motores já baixados.
    pub engines: Vec<String>,
    /// Etapa da instalação em andamento.
    pub stage: Option<String>,
    pub percent: Option<u8>,
    pub error: Option<String>,
}
