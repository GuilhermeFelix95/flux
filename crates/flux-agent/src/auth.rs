//! Credenciais: chave de API ou o plano do ChatGPT (OAuth), em um arquivo só do usuário.

use std::{
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const API_BASE: &str = "https://api.openai.com/v1";

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Auth {
    ApiKey {
        key: String,
    },
    Chatgpt {
        client_id: String,
        access_token: String,
        refresh_token: String,
        #[serde(default)]
        id_token: String,
        #[serde(default)]
        email: String,
        /// Unix, em segundos.
        expires_at: u64,
    },
}

/// Nunca imprime segredos.
impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ApiKey { .. } => f.write_str("Auth::ApiKey"),
            Self::Chatgpt { .. } => f.write_str("Auth::Chatgpt"),
        }
    }
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Auth {
    pub fn api_key(key: impl Into<String>) -> Self {
        Self::ApiKey {
            key: key.into().trim().to_owned(),
        }
    }

    pub(crate) fn bearer(&self) -> &str {
        match self {
            Self::ApiKey { key } => key,
            Self::Chatgpt { access_token, .. } => access_token,
        }
    }

    /// Vence em menos de um minuto?
    pub(crate) fn expired(&self) -> bool {
        matches!(self, Self::Chatgpt { expires_at, .. } if *expires_at <= now() + 60)
    }

    pub fn load(path: &Path) -> Result<Option<Self>> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).with_context(|| {
                format!("credencial ilegível em {}", path.display())
            })?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Grava de uma vez, legível só pelo dono.
    pub fn save(&self, path: &Path) -> Result<()> {
        write_private(path, &serde_json::to_vec_pretty(self)?)
    }
}

pub(crate) fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().context("caminho sem pasta")?;
    std::fs::create_dir_all(dir)?;
    let partial = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&partial)?.write_all(data)?;
    std::fs::rename(&partial, path)?;
    Ok(())
}

/// `$FLUX_AGENT_HOME`, ou `~/.config/flux/agent`.
pub fn home() -> PathBuf {
    if let Some(dir) = std::env::var_os("FLUX_AGENT_HOME").filter(|v| !v.is_empty()) {
        return dir.into();
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        })
        .join("flux/agent")
}

/// O modelo que o usuário escolheu nas Configurações do Flux, se escolheu.
pub fn chosen_model() -> Option<String> {
    let saved = std::env::var("FLUX_AGENT_MODEL")
        .ok()
        .or_else(|| std::fs::read_to_string(home().join("model")).ok())?;
    Some(saved.trim().to_owned()).filter(|m| !m.is_empty())
}

pub fn auth_file() -> PathBuf {
    home().join("auth.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_credential_is_private_and_never_printed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/auth.json");
        assert!(Auth::load(&path).unwrap().is_none());
        let auth = Auth::api_key(" sk-segredo\n");
        auth.save(&path).unwrap();
        assert_eq!(Auth::load(&path).unwrap(), Some(auth.clone()));
        assert_eq!(auth.bearer(), "sk-segredo");
        assert!(!format!("{auth:?}").contains("segredo"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
