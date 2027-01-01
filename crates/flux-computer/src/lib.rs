//! Controle do desktop real do usuário: ver a tela, mover o mouse e digitar.

mod action;
#[cfg(target_os = "linux")]
mod elements;
mod launch;
#[cfg(target_os = "linux")]
pub use elements::Elements;
pub use launch::{App, find_app};
mod keys;
#[cfg(target_os = "linux")]
mod linux;
mod view;

/// Atalho global de parada, como o usuário o lê.
pub const STOP_SHORTCUT: &str = "Ctrl+Alt+Esc";

pub use action::{Action, Outcome};
pub use keys::{Key, keysym, parse_chord, strokes};
#[cfg(target_os = "linux")]
pub use linux::{Desktop, on_stop_shortcut};
#[cfg(windows)]
mod uia;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Desktop, on_stop_shortcut};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{Desktop, SCREEN_CHECK_FLAG, on_stop_shortcut, screen_allowed};
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod unsupported;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub use unsupported::{Desktop, on_stop_shortcut};
pub use view::View;

/// Um monitor no espaço lógico do desktop.
#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Monitor {
    /// Posição dentro deste monitor, se o ponto cair nele.
    pub fn local(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (dx, dy) = (x - f64::from(self.x), y - f64::from(self.y));
        (dx >= 0.0 && dy >= 0.0 && dx < f64::from(self.width) && dy < f64::from(self.height))
            .then_some((dx, dy))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O daemon executa as ações numa tarefa que troca de thread.
    #[test]
    fn actions_can_run_on_any_thread() {
        fn send<T: Send>(_: T) {}
        let _ = |desktop: &mut Desktop, action: &Action, stop: &std::sync::atomic::AtomicBool| {
            send(desktop.perform(action, stop));
        };
        let _ = || send(on_stop_shortcut(|| {}));
    }

    #[test]
    fn a_point_maps_to_the_monitor_that_holds_it() {
        let right = Monitor {
            x: 1920,
            y: 0,
            width: 1280,
            height: 720,
        };
        assert_eq!(right.local(2000.0, 10.0), Some((80.0, 10.0)));
        assert_eq!(right.local(100.0, 10.0), None);
        assert_eq!(right.local(3200.0, 10.0), None);
    }
}
