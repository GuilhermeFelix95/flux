//! Ícones embutidos no binário.

use std::borrow::Cow;

use gpui_kit::{AssetSource, SharedString};

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        let bytes: &[u8] = match path {
            "icons/side.svg" => include_bytes!("../assets/icons/side.svg"),
            "icons/side-right.svg" => include_bytes!("../assets/icons/side-right.svg"),
            "icons/bell.svg" => include_bytes!("../assets/icons/bell.svg"),
            "icons/cube.svg" => include_bytes!("../assets/icons/cube.svg"),
            "icons/chevron-left.svg" => include_bytes!("../assets/icons/chevron-left.svg"),
            "icons/chevron-right.svg" => include_bytes!("../assets/icons/chevron-right.svg"),
            "icons/plus.svg" => include_bytes!("../assets/icons/plus.svg"),
            "icons/moon.svg" => include_bytes!("../assets/icons/moon.svg"),
            "icons/sun.svg" => include_bytes!("../assets/icons/sun.svg"),
            "icons/term.svg" => include_bytes!("../assets/icons/term.svg"),
            "icons/split.svg" => include_bytes!("../assets/icons/split.svg"),
            "icons/move.svg" => include_bytes!("../assets/icons/move.svg"),
            "icons/grip.svg" => include_bytes!("../assets/icons/grip.svg"),
            "icons/x.svg" => include_bytes!("../assets/icons/x.svg"),
            "icons/mic.svg" => include_bytes!("../assets/icons/mic.svg"),
            "icons/folder.svg" => include_bytes!("../assets/icons/folder.svg"),
            "icons/loader.svg" => include_bytes!("../assets/icons/loader.svg"),
            "icons/minus.svg" => include_bytes!("../assets/icons/minus.svg"),
            "icons/square.svg" => include_bytes!("../assets/icons/square.svg"),
            "icons/agent.svg" => include_bytes!("../assets/icons/agent.svg"),
            "icons/up.svg" => include_bytes!("../assets/icons/up.svg"),
            "icons/shield.svg" => include_bytes!("../assets/icons/shield.svg"),
            "icons/stop.svg" => include_bytes!("../assets/icons/stop.svg"),
            "icons/undo.svg" => include_bytes!("../assets/icons/undo.svg"),
            "icons/diff.svg" => include_bytes!("../assets/icons/diff.svg"),
            "icons/ci-ring.svg" => include_bytes!("../assets/icons/ci-ring.svg"),
            "icons/ci-check.svg" => include_bytes!("../assets/icons/ci-check.svg"),
            "icons/ci-cross.svg" => include_bytes!("../assets/icons/ci-cross.svg"),
            "icons/ci-hand.svg" => include_bytes!("../assets/icons/ci-hand.svg"),
            "icons/ci-dash.svg" => include_bytes!("../assets/icons/ci-dash.svg"),
            "icons/pencil.svg" => include_bytes!("../assets/icons/pencil.svg"),
            "icons/check.svg" => include_bytes!("../assets/icons/check.svg"),
            "icons/checks.svg" => include_bytes!("../assets/icons/checks.svg"),
            "icons/copy.svg" => include_bytes!("../assets/icons/copy.svg"),
            "icons/claude.svg" => include_bytes!("../assets/icons/claude.svg"),
            "icons/codex.svg" => include_bytes!("../assets/icons/codex.svg"),
            "icons/opencode.svg" => include_bytes!("../assets/icons/opencode.svg"),
            "icons/antigravity.svg" => include_bytes!("../assets/icons/antigravity.svg"),
            "icons/pi.svg" => include_bytes!("../assets/icons/pi.svg"),
            "icons/usage.svg" => include_bytes!("../assets/icons/usage.svg"),
            "icons/settings.svg" => include_bytes!("../assets/icons/settings.svg"),
            "icons/branch.svg" => include_bytes!("../assets/icons/branch.svg"),
            "icons/refresh.svg" => include_bytes!("../assets/icons/refresh.svg"),
            "icons/trash.svg" => include_bytes!("../assets/icons/trash.svg"),
            "icons/paperclip.svg" => include_bytes!("../assets/icons/paperclip.svg"),
            "icons/image.svg" => include_bytes!("../assets/icons/image.svg"),
            "icons/file.svg" => include_bytes!("../assets/icons/file.svg"),
            "icons/globe.svg" => include_bytes!("../assets/icons/globe.svg"),
            "icons/grid.svg" => include_bytes!("../assets/icons/grid.svg"),
            "icons/orch.svg" => include_bytes!("../assets/icons/orch.svg"),
            "brand/flux-icon.png" => include_bytes!("../assets/brand/flux-icon.png"),
            _ => return Ok(None),
        };
        Ok(Some(Cow::Borrowed(bytes)))
    }

    fn list(&self, _: &str) -> gpui_kit::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
