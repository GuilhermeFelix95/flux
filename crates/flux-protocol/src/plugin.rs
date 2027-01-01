use std::collections::BTreeMap;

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
    /// `"tab"`, `"left"`, `"right"`, `"bottom"` ou `"float"`.
    #[serde(default = "default_place")]
    pub place: String,
    /// Largura ou altura inicial, em px.
    #[serde(default)]
    pub size: Option<u32>,
    /// Âncora para `place = "float"`: `"top-right"` (padrão), `"top-left"`,
    /// `"bottom-right"`, `"bottom-left"` ou `"center"`.
    #[serde(default)]
    pub anchor: Option<String>,
    /// Largura inicial para `place = "float"`, em px.
    #[serde(default)]
    pub width: Option<u32>,
    /// Altura inicial para `place = "float"`, em px.
    #[serde(default)]
    pub height: Option<u32>,
    /// `"manual"` ou `"startup"`.
    #[serde(default = "default_open")]
    pub open: String,
}

fn default_place() -> String {
    "right".into()
}

fn default_open() -> String {
    "manual".into()
}

fn default_kind() -> String {
    "ui".into()
}

/// Tema já validado pelo daemon: cores em `0xRRGGBB`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginTheme {
    pub id: String,
    pub name: String,
    pub dark: bool,
    pub colors: BTreeMap<String, u32>,
    /// Vazio (herda o tema base) ou as 16 cores do terminal.
    pub ansi: Vec<u32>,
    /// Muda quando o arquivo da imagem de fundo muda, para a interface recarregá-la.
    #[serde(default)]
    pub background_stamp: u64,
    /// Caminho absoluto validado de uma imagem de fundo local (png/jpg/webp).
    #[serde(default)]
    pub background_image: Option<String>,
    /// Opacidade da imagem de fundo (`0.0..=1.0`, padrão `0.22`).
    #[serde(default)]
    pub background_opacity: Option<f32>,
}

/// Região da interface do Flux substituível por um plugin (`[[contributes.slots]]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotKind {
    Sidebar,
    Tabbar,
    Header,
}

impl SlotKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sidebar => "sidebar",
            Self::Tabbar => "tabbar",
            Self::Header => "header",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sidebar" => Some(Self::Sidebar),
            "tabbar" => Some(Self::Tabbar),
            "header" => Some(Self::Header),
            _ => None,
        }
    }
}

/// Contribuição de slot declarada no `plugin.toml` (`[[contributes.slots]]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSlotSpec {
    pub id: String,
    pub slot: SlotKind,
    pub title: String,
    /// Largura sugerida em px (usado em `sidebar`).
    #[serde(default)]
    pub width: Option<u32>,
    /// Altura sugerida em px (usado em `tabbar` e `header`).
    #[serde(default)]
    pub height: Option<u32>,
}

/// Slot disponível para escolha em Configurações (pertencente a um plugin habilitado).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSlotInfo {
    pub plugin_id: String,
    pub plugin_name: String,
    pub spec: PluginSlotSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginKeybindingSpec {
    pub keys: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub block: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeybindingConflict {
    pub keys: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginStatusItemSpec {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginStatusItem {
    pub plugin_id: String,
    pub item_id: String,
    pub text: String,
    pub tone: String,
    #[serde(default)]
    pub tooltip: Option<String>,
    #[serde(default)]
    pub command_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginNotification {
    pub id: String,
    pub plugin_id: String,
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    pub level: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub dir: String,
    pub state: PluginState,
    pub error: Option<String>,
    /// `true` apenas quando o plugin está em `<config_dir>/plugins/` (pode ser removido pelo usuário).
    #[serde(default)]
    pub removable: bool,
    pub commands: Vec<PluginCommandSpec>,
    pub blocks: Vec<PluginBlockSpec>,
    #[serde(default)]
    pub themes: Vec<PluginTheme>,
    #[serde(default)]
    pub slots: Vec<PluginSlotSpec>,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub keybindings: Vec<PluginKeybindingSpec>,
    #[serde(default)]
    pub keybinding_conflicts: Vec<KeybindingConflict>,
    #[serde(default)]
    pub status_items: Vec<PluginStatusItemSpec>,
    /// Versão instalada por um agente e ainda não aplicada pelo usuário.
    #[serde(default)]
    pub pending_version: Option<String>,
    /// Versão anterior, guardada para restaurar.
    #[serde(default)]
    pub previous_version: Option<String>,
    /// Problemas que não impedem o plugin de carregar.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// O plugin envia instruções aos agentes enquanto estiver ligado.
    #[serde(default)]
    pub instructions: bool,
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
