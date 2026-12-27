//! Onde cada bloco de plugin aparece: aba ou painel.

use flux_protocol::{PluginBlockInstance, PluginBlockSpec, PluginState};

use super::Store;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    Tab,
    Left,
    Right,
    Bottom,
    Float,
}

impl Place {
    pub const ALL: [(Place, &'static str); 5] = [
        (Place::Left, "Esquerda"),
        (Place::Right, "Direita"),
        (Place::Bottom, "Baixo"),
        (Place::Tab, "Aba"),
        (Place::Float, "Flutuante"),
    ];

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

fn key(plugin_id: &str, block_id: &str) -> String {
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
        self.sync_visible();
    }

    /// Abre, uma vez por sessão, os painéis marcados com `open = "startup"`.
    pub(super) fn open_startup_blocks(&mut self) {
        if !self.blocks_loaded || self.workspace.is_none() {
            return;
        }
        let pending: Vec<(String, String)> = self
            .plugins
            .iter()
            .filter(|p| p.state != PluginState::Disabled)
            .flat_map(|p| {
                p.blocks
                    .iter()
                    .filter(|b| b.open == "startup")
                    .map(|b| (p.id.clone(), b.id.clone()))
            })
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
