//! Onde cada bloco de plugin aparece: aba ou painel.

use flux_protocol::{PluginBlockInstance, PluginBlockSpec, PluginState, tr};

use super::Store;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    Tab,
    Left,
    Right,
    Bottom,
    Float,
}

pub struct PlaceMenu;

impl IntoIterator for PlaceMenu {
    type Item = (Place, &'static str);
    type IntoIter = std::array::IntoIter<(Place, &'static str), 5>;

    fn into_iter(self) -> Self::IntoIter {
        [
            (Place::Left, tr!("Esquerda", "Left")),
            (Place::Right, tr!("Direita", "Right")),
            (Place::Bottom, tr!("Baixo", "Bottom")),
            (Place::Tab, tr!("Aba", "Tab")),
            (Place::Float, tr!("Flutuante", "Floating")),
        ]
        .into_iter()
    }
}

impl Place {
    pub const ALL: PlaceMenu = PlaceMenu;

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tab => "tab",
            Self::Left => "left",
            Self::Right => "right",
            Self::Bottom => "bottom",
            Self::Float => "float",
        }
    }

    /// Valor desconhecido vira sidebar direita.
    pub fn parse(text: &str) -> Self {
        match text {
            "tab" => Self::Tab,
            "left" => Self::Left,
            "bottom" => Self::Bottom,
            "float" => Self::Float,
            _ => Self::Right,
        }
    }
}

pub(super) fn key(plugin_id: &str, block_id: &str) -> String {
    format!("{plugin_id}/{block_id}")
}

impl Store {
    pub fn block_spec(&self, plugin_id: &str, block_id: &str) -> Option<&PluginBlockSpec> {
        self.plugins
            .iter()
            .find(|p| p.id == plugin_id)?
            .blocks
            .iter()
            .find(|b| b.id == block_id)
    }

    /// A escolha do usuário vale sobre o `plugin.toml`. Blocos `tui` ficam em aba.
    pub fn place_for(&self, plugin_id: &str, block_id: &str) -> Place {
        let spec = self.block_spec(plugin_id, block_id);
        if spec.is_some_and(|s| s.kind == "tui") {
            return Place::Tab;
        }
        self.places
            .get(&key(plugin_id, block_id))
            .or(spec.map(|s| &s.place))
            .map_or(Place::Right, |p| Place::parse(p))
    }

    pub fn docked(&self, place: Place) -> Vec<PluginBlockInstance> {
        self.plugin_blocks
            .iter()
            .filter(|b| self.place_for(&b.plugin_id, &b.block_id) == place)
            .cloned()
            .collect()
    }

    pub fn move_block(&mut self, block: &PluginBlockInstance, place: Place) {
        self.places.insert(
            key(&block.plugin_id, &block.block_id),
            place.as_str().into(),
        );
        if place == Place::Tab {
            self.workspace = block.workspace_id.clone();
            self.active = Some(block.id.clone());
            self.focused = Some(block.id.clone());
        } else {
            self.dock_active.insert(place, block.id.clone());
        }
        self.mark_prefs_dirty();
        self.sync_visible();
    }

    /// Abre, uma vez por sessão, os painéis marcados com `open = "startup"`
    /// e os blocos que estavam abertos ao fechar o Flux.
    pub(super) fn open_startup_blocks(&mut self) {
        if !self.blocks_loaded || self.workspace.is_none() {
            return;
        }
        let mut pending: Vec<(String, String)> = self
            .plugins
            .iter()
            .filter(|p| p.state != PluginState::Disabled)
            .flat_map(|p| {
                p.blocks
                    .iter()
                    .filter(|b| b.open == "startup")
                    .map(|b| (p.id.clone(), b.id.clone()))
            })
            .collect();
        for saved in self.open_blocks.clone() {
            if let Some((pid, bid)) = saved.split_once('/') {
                let enabled = self.plugins.iter().any(|p| {
                    p.id == pid
                        && p.state != PluginState::Disabled
                        && p.blocks.iter().any(|b| b.id == bid)
                });
                if enabled && !pending.iter().any(|(p, b)| p == pid && b == bid) {
                    pending.push((pid.to_owned(), bid.to_owned()));
                }
            }
        }
        let pending: Vec<(String, String)> = pending
            .into_iter()
            .filter(|(p, b)| !self.startup_done.contains(&key(p, b)))
            .collect();
        for (plugin_id, block_id) in pending {
            self.startup_done.insert(key(&plugin_id, &block_id));
            let open = self
                .plugin_blocks
                .iter()
                .any(|i| i.plugin_id == plugin_id && i.block_id == block_id);
            if !open {
                self.open_plugin_block(&plugin_id, &block_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_place_falls_back_to_right() {
        for (place, _) in Place::ALL {
            assert_eq!(Place::parse(place.as_str()), place);
        }
        assert_eq!(Place::parse("topo"), Place::Right);
    }
}
