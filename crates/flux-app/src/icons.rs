//! Ícones embutidos no binário.

use std::borrow::Cow;

use gpui_kit::{AssetSource, SharedString};

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        let bytes: &[u8] = match path {
            "icons/side.svg" => include_bytes!("../assets/icons/side.svg"),
            "icons/bell.svg" => include_bytes!("../assets/icons/bell.svg"),
            "icons/plus.svg" => include_bytes!("../assets/icons/plus.svg"),
            "icons/moon.svg" => include_bytes!("../assets/icons/moon.svg"),
            "icons/sun.svg" => include_bytes!("../assets/icons/sun.svg"),
            "icons/term.svg" => include_bytes!("../assets/icons/term.svg"),
            "icons/split.svg" => include_bytes!("../assets/icons/split.svg"),
            "icons/x.svg" => include_bytes!("../assets/icons/x.svg"),
            "icons/folder.svg" => include_bytes!("../assets/icons/folder.svg"),
            "icons/loader.svg" => include_bytes!("../assets/icons/loader.svg"),
            "icons/minus.svg" => include_bytes!("../assets/icons/minus.svg"),
            "icons/square.svg" => include_bytes!("../assets/icons/square.svg"),
            _ => return Ok(None),
        };
        Ok(Some(Cow::Borrowed(bytes)))
    }

    fn list(&self, _: &str) -> gpui_kit::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
