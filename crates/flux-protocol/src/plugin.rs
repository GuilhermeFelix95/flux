use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    #[default]
    Stopped,
    Running,
    Crashed,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCommandSpec {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginBlockSpec {
    pub id: String,
    pub title: String,
    /// `"ui"` (árvore `UiNode`) ou `"tui"` (processo em bloco terminal).
    #[serde(default = "default_kind")]
    pub kind: String,
}

fn default_kind() -> String {
    "ui".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub dir: String,
    pub state: PluginState,
    pub error: Option<String>,
    pub commands: Vec<PluginCommandSpec>,
    pub blocks: Vec<PluginBlockSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginBlockInstance {
    pub id: String,
    pub plugin_id: String,
    pub block_id: String,
    pub title: String,
    pub workspace_id: Option<String>,
    /// `"ui"` ou `"tui"`.
    pub kind: String,
    /// Preenchido quando `kind == "tui"`.
    pub terminal_id: Option<String>,
    /// Árvore `UiNode` v1 enviada pelo plugin via `ui/update`.
    pub root: Option<Value>,
}
