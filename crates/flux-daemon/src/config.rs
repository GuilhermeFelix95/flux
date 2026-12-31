//! `config.toml`, conforme `specs/03-database-and-storage.md`.

use flux_protocol::trf;
use std::{collections::BTreeMap, fs, io::ErrorKind, path::Path};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub general: General,
    pub workspaces: Workspaces,
    pub terminal: Terminal,
    pub acp: Acp,
    pub plugins: Plugins,
    pub keybindings: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct General {
    pub theme: String,
    pub font_ui: String,
    pub font_mono: String,
    pub font_mono_size: f32,
    pub default_shell: String,
}

impl Default for General {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            font_ui: "Geist".into(),
            font_mono: "Geist Mono".into(),
            font_mono_size: 12.5,
            default_shell: String::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Workspaces {
    pub default_use_worktree: bool,
    pub worktrees_dir: String,
    pub checkpoint_max_per_thread: u32,
    pub checkpoint_retention_days: u32,
}

impl Default for Workspaces {
    fn default() -> Self {
        Self {
            default_use_worktree: true,
            worktrees_dir: String::new(),
            checkpoint_max_per_thread: 50,
            checkpoint_retention_days: 30,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Terminal {
    pub scrollback_lines: u32,
    pub max_scrollback_mb: u32,
    pub idle_threshold_ms: u64,
    pub osc_7501_enabled: bool,
}

impl Default for Terminal {
    fn default() -> Self {
        Self {
            scrollback_lines: 10_000,
            max_scrollback_mb: 16,
            idle_threshold_ms: 2500,
            osc_7501_enabled: true,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Ask,
    AutoEdit,
    Autonomous,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AutoEdit => "auto_edit",
            Self::Autonomous => "autonomous",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Acp {
    pub default_permission_mode: PermissionMode,
    pub default_provider: String,
    pub providers: BTreeMap<String, Provider>,
    /// Modelo reserva aprovado pelo usuário. Ausente: nunca há troca automática.
    pub reserve: Option<Reserve>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reserve {
    pub provider: String,
    pub model: Option<String>,
}

impl Default for Acp {
    fn default() -> Self {
        Self {
            default_permission_mode: PermissionMode::Ask,
            default_provider: "claude".into(),
            providers: BTreeMap::new(),
            reserve: None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub command: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Plugins {
    pub enabled: bool,
    pub extra_paths: Vec<String>,
    pub rpc_timeout_ms: u64,
    pub disabled: Vec<String>,
}

impl Default for Plugins {
    fn default() -> Self {
        Self {
            enabled: true,
            extra_paths: Vec::new(),
            rpc_timeout_ms: 5000,
            disabled: Vec::new(),
        }
    }
}

impl Config {
    /// Arquivo ausente significa configuração padrão.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error).with_context(|| format!("ler {}", path.display())),
        };
        Self::parse(&text).with_context(|| {
            trf!(
                "config inválida em {}",
                "invalid config in {}",
                path.display()
            )
        })
    }

    pub fn parse(text: &str) -> Result<Self> {
        let config: Self = toml::from_str(text)?;
        ensure!(
            config.general.font_mono_size > 0.0,
            "general.font_mono_size deve ser maior que zero"
        );
        for (name, provider) in &config.acp.providers {
            ensure!(
                !provider.command.is_empty(),
                trf!(
                    "acp.providers.{name}.command não pode ser vazio",
                    "acp.providers.{name}.command cannot be empty"
                )
            );
        }
        ensure!(
            config.plugins.rpc_timeout_ms > 0,
            "plugins.rpc_timeout_ms deve ser maior que zero"
        );
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_rpc_timeout_defaults_and_parses() {
        assert_eq!(Config::default().plugins.rpc_timeout_ms, 5_000);
        assert_eq!(Config::parse("").unwrap().plugins.rpc_timeout_ms, 5_000);
        assert_eq!(
            Config::parse("[plugins]\nrpc_timeout_ms = 250\n")
                .unwrap()
                .plugins
                .rpc_timeout_ms,
            250
        );
    }

    #[test]
    fn rejects_zero_plugins_rpc_timeout() {
        let error = Config::parse("[plugins]\nrpc_timeout_ms = 0\n").unwrap_err();
        assert!(
            error.to_string().contains("plugins.rpc_timeout_ms"),
            "{error:#}"
        );
    }
}
