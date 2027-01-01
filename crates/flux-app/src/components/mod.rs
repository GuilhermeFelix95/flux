//! Peças visuais sem estado. Cores e medidas vêm de `theme`.

mod avatar;
mod button;
mod icon;
mod row;
mod status;
mod surface;
mod switch;

pub use avatar::square;
pub use button::{ButtonKind, button};
pub use icon::{icon, icon_button, icon_button_colored};
pub use row::{hover_action, row};
#[cfg(test)]
pub use status::FINISH_BLINK_MS;
pub use status::{dot, spinner, state_glyph};
pub use surface::{backdrop, card, dialog, tray};
pub use switch::switch_track;
