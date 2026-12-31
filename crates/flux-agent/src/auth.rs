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
        /// Um id de `PROVIDERS`, ou `custom`. Credenciais antigas não têm: são da OpenAI.
        #[serde(default = "openai")]
        provider: String,
        /// Só para `custom`.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        base_url: String,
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

/// Provedores de chave que falam a Responses API.
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub base: &'static str,
    /// Endereço que só responde bem a uma chave válida (algumas listas de modelos são públicas).
    pub(crate) check: &'static str,
}

pub const PROVIDERS: [Provider; 5] = [
    Provider {
        id: "openai",
        name: "OpenAI",
        base: "https://api.openai.com/v1",
        check: "https://api.openai.com/v1/models",
    },
    Provider {
        id: "opencode",
        name: "OpenCode",
        base: "https://opencode.ai/inference/openai/v1",
        check: "https://opencode.ai/console/api/v1/models",
    },
    Provider {
        id: "opencode-go",
        name: "OpenCode Go",
        base: "https://opencode.ai/inference/go/openai/v1",
        check: "https://opencode.ai/console/api/v1/models",
    },
    Provider {
        id: "openkodo",
        name: "OpenKodo",
        base: "https://api.openkodo.ai/v1",
        check: "https://api.openkodo.ai/api/plugin/usage",
    },
    Provider {
        id: "openrouter",
        name: "OpenRouter",
        base: "https://openrouter.ai/api/v1",
        check: "https://openrouter.ai/api/v1/key",
    },
];

fn openai() -> String {
    "openai".to_owned()
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Auth {
    /// Chave da OpenAI.
    pub fn api_key(key: impl Into<String>) -> Self {
        Self::ApiKey {
            key: key.into().trim().to_owned(),
            provider: openai(),
            base_url: String::new(),
        }
    }

    /// Chave de um dos `PROVIDERS`, ou `custom` com o endereço da API.
    pub fn provider_key(key: impl Into<String>, provider: &str, base_url: &str) -> Result<Self> {
        let base_url = base_url.trim().trim_end_matches('/');
        if provider == "custom" {
            // A chave só viaja cifrada, salvo para um servidor nesta máquina.
            let safe = url::Url::parse(base_url).is_ok_and(|url| {
                url.scheme() == "https"
                    || (url.scheme() == "http"
                        && matches!(url.host_str(), Some("localhost" | "127.0.0.1")))
            });
            anyhow::ensure!(safe, "o endereço precisa começar com https://");
        } else {
            anyhow::ensure!(
                PROVIDERS.iter().any(|p| p.id == provider),
                "provedor desconhecido: {provider}"
            );
        }
        Ok(Self::ApiKey {
            key: key.into().trim().to_owned(),
            provider: provider.to_owned(),
            base_url: if provider == "custom" {
                base_url.to_owned()
            } else {
                String::new()
            },
        })
    }

    /// Nome da conta: `chatgpt` ou o provedor da chave.
    pub fn id(&self) -> &str {
        match self {
            Self::ApiKey { provider, .. } => provider,
            Self::Chatgpt { .. } => "chatgpt",
        }
    }

    /// Como a conta aparece no seletor de modelos.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Chatgpt { .. } => "ChatGPT",
            Self::ApiKey { .. } if self.provider() == "openai" => "API OpenAI",
            Self::ApiKey { .. } => self.known().map_or("API própria", |p| p.name),
        }
    }

    /// `openai` também para a assinatura do ChatGPT.
    pub fn provider(&self) -> &str {
        match self {
            Self::ApiKey { provider, .. } => provider,
            Self::Chatgpt { .. } => "openai",
        }
    }

    pub(crate) fn known(&self) -> Option<&'static Provider> {
        PROVIDERS.iter().find(|p| p.id == self.provider())
    }

    pub(crate) fn base(&self) -> String {
        match (self.known(), self) {
            (Some(provider), _) => provider.base.to_owned(),
            (None, Self::ApiKey { base_url, .. }) => base_url.clone(),
            (None, Self::Chatgpt { .. }) => PROVIDERS[0].base.to_owned(),
        }
    }

    pub(crate) fn bearer(&self) -> &str {
        match self {
            Self::ApiKey { key, .. } => key,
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

/// Cada conta fica no seu arquivo, `auth/<id>.json`: entrar em uma não derruba as outras.
pub fn file(home: &Path, id: &str) -> PathBuf {
    home.join("auth").join(format!("{id}.json"))
}

/// As contas ligadas: o ChatGPT primeiro, depois as chaves na ordem de `PROVIDERS`.
pub fn connections(home: &Path) -> Vec<(Auth, PathBuf)> {
    // Antes havia uma conta só, em `auth.json`.
    let single = home.join("auth.json");
    if let Ok(Some(auth)) = Auth::load(&single) {
        let target = file(home, auth.id());
        if !target.exists() && auth.save(&target).is_ok() {
            let _ = std::fs::remove_file(&single);
        }
    }
    std::iter::once("chatgpt")
        .chain(PROVIDERS.iter().map(|p| p.id))
        .chain(["custom"])
        .filter_map(|id| {
            let path = file(home, id);
            Some((Auth::load(&path).ok().flatten()?, path))
        })
        .collect()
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
