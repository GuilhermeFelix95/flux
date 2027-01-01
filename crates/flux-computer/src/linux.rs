//! Linux: portais do desktop (funcionam no GNOME e no KDE em Wayland).

use anyhow::{Context, Result};
use ashpd::desktop::{
    PersistMode, Session,
    global_shortcuts::{GlobalShortcuts, NewShortcut},
    remote_desktop::{
        DeviceType, KeyState, NotifyKeyboardKeysymOptions, NotifyPointerAxisOptions,
        NotifyPointerButtonOptions, NotifyPointerMotionAbsoluteOptions, RemoteDesktop,
        SelectDevicesOptions, StartOptions,
    },
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
    screenshot::Screenshot,
};
use futures_lite::StreamExt;

use crate::{Button, Key, Monitor, View, elements::Elements};

/// Registra o atalho de parada e chama `pressed` a cada toque. Só retorna se o sistema
/// recusar ou encerrar o registro. No GNOME, o usuário confirma na primeira vez.
pub async fn on_stop_shortcut(pressed: impl Fn()) -> Result<()> {
    const ID: &str = "computer-stop";
    let portal = GlobalShortcuts::new().await?;
    let session = portal.create_session(Default::default()).await?;
    let mut activated = portal.receive_activated().await?;
    let shortcut = NewShortcut::new(ID, "Parar o controle do computador (Flux)")
        .preferred_trigger("CTRL+ALT+Escape");
    let bound = portal
        .bind_shortcuts(&session, &[shortcut], None, Default::default())
        .await?
        .response()
        .context("o atalho de parada não foi autorizado")?;
    for bound in bound.shortcuts() {
        eprintln!("atalho de parada: {}", bound.trigger_description());
    }
    while let Some(event) = activated.next().await {
        if event.shortcut_id() == ID {
            pressed();
        }
    }
    anyhow::bail!("o sistema encerrou o atalho de parada")
}

pub struct Desktop {
    remote: RemoteDesktop,
    session: Session<RemoteDesktop>,
    /// Cada monitor com o nó que o portal usa para receber posições.
    monitors: Vec<(u32, Monitor)>,
    /// A captura a que as coordenadas do agente se referem.
    pub(crate) view: Option<View>,
    elements: Option<Elements>,
    /// Janelas que surgiram por um pedido de abrir: as únicas que dá para fechar.
    pub(crate) opened: std::collections::HashSet<String>,
}

impl Desktop {
    /// Abre o controle remoto. Na primeira vez o sistema pergunta ao usuário; o token
    /// devolvido evita a pergunta nas próximas.
    pub async fn open(token: Option<&str>) -> Result<(Self, Option<String>)> {
        let remote = RemoteDesktop::new().await?;
        let screencast = Screencast::new().await?;
        let session = remote.create_session(Default::default()).await?;
        remote
            .select_devices(
                &session,
                SelectDevicesOptions::default()
                    .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(token),
            )
            .await?
            .response()?;
        screencast
            .select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_cursor_mode(CursorMode::EMBEDDED)
                    .set_sources(SourceType::MONITOR)
                    .set_multiple(true),
            )
            .await?
            .response()?;
        let selected = remote
            .start(&session, None, StartOptions::default())
            .await?
            .response()
            .context("o controle remoto não foi autorizado")?;
        let monitors = selected
            .streams()
            .iter()
            .map(|stream| {
                let (x, y) = stream.position().unwrap_or_default();
                let (width, height) = stream.size().unwrap_or_default();
                let monitor = Monitor {
                    x,
                    y,
                    width,
                    height,
                };
                (stream.pipe_wire_node_id(), monitor)
            })
            .collect();
        let token = selected.restore_token().map(str::to_owned);
        let desktop = Self {
            remote,
            session,
            monitors,
            view: None,
            elements: None,
            opened: Default::default(),
        };
        Ok((desktop, token))
    }

    pub async fn elements(&mut self) -> Result<String> {
        if self.elements.is_none() {
            self.elements = Some(Elements::open().await?);
        }
        self.elements
            .as_mut()
            .context("sem acessibilidade")?
            .list()
            .await
    }

    /// Janelas abertas: nome do app e identificação.
    pub async fn windows(&mut self) -> Vec<(String, String)> {
        if self.elements.is_none() {
            self.elements = Elements::open().await.ok();
        }
        match &self.elements {
            Some(elements) => elements.windows().await.unwrap_or_default(),
            None => Vec::new(),
        }
    }

    pub fn front_window(&self) -> Option<String> {
        self.elements.as_ref()?.front_window()
    }

    pub async fn press(&self, element: usize) -> Result<()> {
        if !self.listed()?.press(element).await? {
            // Itens de lista sem ação própria respondem ao Enter.
            let enter = crate::keysym('\n');
            self.key(enter, true).await?;
            self.key(enter, false).await?;
        }
        Ok(())
    }

    pub async fn set_text(&self, element: usize, text: &str) -> Result<()> {
        self.listed()?.set_text(element, text).await
    }

    fn listed(&self) -> Result<&Elements> {
        self.elements.as_ref().context("liste os elementos antes")
    }

    pub fn monitors(&self) -> Vec<Monitor> {
        self.monitors.iter().map(|(_, m)| m.clone()).collect()
    }

    /// PNG da área de trabalho inteira. O arquivo criado pelo portal é apagado.
    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        let shot = Screenshot::request()
            .interactive(false)
            .modal(false)
            .send()
            .await?
            .response()
            .context("a captura de tela foi negada")?;
        let uri = shot.uri().as_str();
        let path = uri_path(uri).with_context(|| format!("captura fora do disco: {uri}"))?;
        let png = std::fs::read(&path)?;
        let _ = std::fs::remove_file(&path);
        Ok(png)
    }

    pub async fn move_to(&self, x: f64, y: f64) -> Result<()> {
        let (node, (x, y)) = self
            .monitors
            .iter()
            .find_map(|(node, m)| Some((*node, m.local(x, y)?)))
            .with_context(|| format!("({x}, {y}) está fora da tela"))?;
        self.remote
            .notify_pointer_motion_absolute(
                &self.session,
                node,
                x,
                y,
                NotifyPointerMotionAbsoluteOptions::default(),
            )
            .await?;
        Ok(())
    }

    pub async fn button(&self, button: Button, pressed: bool) -> Result<()> {
        // Códigos de botão do kernel (linux/input-event-codes.h).
        let code = match button {
            Button::Left => 0x110,
            Button::Right => 0x111,
            Button::Middle => 0x112,
        };
        self.remote
            .notify_pointer_button(
                &self.session,
                code,
                state(pressed),
                NotifyPointerButtonOptions::default(),
            )
            .await?;
        Ok(())
    }

    /// Rolagem em pixels lógicos; positivo desce e vai para a direita.
    pub async fn scroll(&self, dx: f64, dy: f64) -> Result<()> {
        self.remote
            .notify_pointer_axis(
                &self.session,
                dx,
                dy,
                NotifyPointerAxisOptions::default().set_finish(true),
            )
            .await?;
        Ok(())
    }

    pub async fn key(&self, key: Key, pressed: bool) -> Result<()> {
        self.remote
            .notify_keyboard_keysym(
                &self.session,
                key.0,
                state(pressed),
                NotifyKeyboardKeysymOptions::default(),
            )
            .await?;
        Ok(())
    }

    pub async fn close(self) -> Result<()> {
        self.session.close().await?;
        Ok(())
    }
}

fn state(pressed: bool) -> KeyState {
    if pressed {
        KeyState::Pressed
    } else {
        KeyState::Released
    }
}

/// `file:///home/u/Captura%20de%20tela.png` vira o caminho no disco.
fn uri_path(uri: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut rest = uri.strip_prefix("file://")?.bytes();
    let mut path = Vec::new();
    while let Some(byte) = rest.next() {
        if byte != b'%' {
            path.push(byte);
            continue;
        }
        let hex = [rest.next()?, rest.next()?];
        path.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
    }
    Some(std::ffi::OsString::from_vec(path).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_uris_are_decoded() {
        let path = uri_path("file:///tmp/Captura%20de%20tela%20%C3%A9.png").unwrap();
        assert_eq!(path.to_str(), Some("/tmp/Captura de tela é.png"));
        assert_eq!(uri_path("https://x/y.png"), None);
    }
}
