//! Estado do painel Navegador: o último quadro da tela e o que o agente fez.

use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use flux_protocol::tr;
use gpui_kit::RenderImage;
use serde_json::{Value, json};

use super::{Request, Store};

/// Quadro decodificado e o tamanho da página em pixels CSS.
pub struct Shot {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
}

impl Shot {
    /// Decodifica `browser.frame`; roda na thread de leitura, fora da interface.
    pub(crate) fn decode(params: &Value) -> Option<Self> {
        let jpeg = BASE64.decode(params["data"].as_str()?).ok()?;
        let mut pixels = image::load_from_memory(&jpeg).ok()?.into_rgba8();
        // O GPUI espera BGRA.
        pixels.pixels_mut().for_each(|p| p.0.swap(0, 2));
        let size = |key: &str, fallback: u32| {
            params[key]
                .as_f64()
                .filter(|v| *v > 0.)
                .map_or(fallback as f32, |v| v as f32)
        };
        let (width, height) = (
            size("width", pixels.width()),
            size("height", pixels.height()),
        );
        Some(Self {
            image: Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])),
            width,
            height,
        })
    }
}

#[derive(Default)]
pub struct BrowserView {
    pub open: bool,
    /// `true` apenas enquanto `browser.watch` está ativo (painel visível).
    pub watching: bool,
    /// A tela é a da sessão de visitante, usada por bots sem os logins.
    pub guest: bool,
    pub dismissed: bool,
    /// Pede ao Shell para abrir o painel direito no modo Navegador (ação explícita do usuário).
    pub panel_requested: bool,
    /// Pede ao Shell para abrir o Navegador temporariamente sem sobrescrever a preferência do projeto.
    pub temp_requested: bool,
    /// Pede ao Shell para fechar o painel direito se estiver no modo Navegador.
    pub close_requested: bool,
    /// Indica ação recente do agente em segundo plano enquanto o painel não estava visível.
    pub agent_activity: bool,
    pub shot: Option<Shot>,
    /// Último tamanho pedido ao navegador, para não repetir a cada quadro.
    pub viewport_asked: Option<(u32, u32)>,
    pub loading: bool,
    pub failed: bool,
    /// Por que o último "Entrar como" não funcionou.
    pub login_error: Option<String>,
    /// Última ação do agente.
    pub action: Option<&'static str>,
    /// Último endereço digitado, para tentar de novo.
    pub url: String,
}

impl BrowserView {
    pub(super) fn show(&mut self, shot: Option<Shot>) {
        self.shot = shot;
    }
}

fn action_label(action: &str) -> Option<&'static str> {
    Some(match action {
        "open" => tr!("Agente: abriu a página", "Agent: opened the page"),
        "click" | "dblclick" => tr!("Agente: clicou na página", "Agent: clicked on the page"),
        "fill" | "type" => tr!("Agente: preencheu um campo", "Agent: filled a field"),
        "press" => tr!("Agente: apertou uma tecla", "Agent: pressed a key"),
        _ => return None,
    })
}

impl Store {
    /// O painel só existe com o plugin ativo e o Chrome.
    pub fn browser_live(&self) -> bool {
        self.official
            .iter()
            .any(|p| p.id == "browser" && p.active("chrome"))
    }

    pub fn open_browser(&mut self) {
        self.browser.dismissed = false;
        self.browser.panel_requested = true;
        self.browser.temp_requested = false;
        self.browser.close_requested = false;
        self.browser.agent_activity = false;
        self.browser.open = true;
        if self.browser_live() {
            self.set_browser_watching(true);
        }
    }

    /// Abre o navegador temporariamente (ex.: prompt `@flux-browser`) sem sobrescrever a preferência salva do projeto.
    pub(crate) fn open_browser_temp(&mut self) {
        self.browser.dismissed = false;
        self.browser.temp_requested = true;
        self.browser.close_requested = false;
        self.browser.agent_activity = false;
        self.browser.open = true;
        if self.browser_live() {
            self.set_browser_watching(true);
        }
    }

    /// Ativa ou pausa a transmissão `browser.watch`/`browser.unwatch`, preservando sessão/URL.
    /// Troca a sessão mostrada; a tela e o endereço da anterior não valem para a outra.
    pub fn set_browser_guest(&mut self, guest: bool) {
        if self.browser.guest == guest {
            return;
        }
        self.set_browser_watching(false);
        self.browser.guest = guest;
        self.browser.url.clear();
        self.browser.show(None);
    }

    pub fn set_browser_watching(&mut self, watch: bool) {
        if watch {
            if !self.connected || !self.browser_live() || self.browser.dismissed {
                return;
            }
            self.browser.open = true;
            self.browser.agent_activity = false;
            if !self.browser.watching {
                self.browser.watching = true;
                self.link.set_browser_watching(true);
                let params = json!({"guest": self.browser.guest});
                self.call(Request::Other, "browser.watch", params);
            }
        } else if self.browser.watching {
            self.browser.watching = false;
            self.link.set_browser_watching(false);
            if self.connected {
                self.call(Request::Other, "browser.unwatch", json!({}));
            }
        }
    }

    #[cfg(test)]
    pub fn close_browser(&mut self) {
        self.set_browser_watching(false);
        if self.browser.open {
            self.browser.dismissed = true;
            self.browser.open = false;
            self.browser.loading = false;
            self.browser.failed = false;
            self.browser.action = None;
            self.browser.show(None);
        }
        self.browser.panel_requested = false;
        self.browser.temp_requested = false;
        self.browser.close_requested = true;
    }

    /// Para apenas a transmissão ao vivo quando o motor Chrome fica indisponível,
    /// mantendo o painel direito aberto para mostrar o aviso e ação para Configurações.
    pub(super) fn stop_browser_stream(&mut self) {
        self.set_browser_watching(false);
        if self.browser.open {
            self.browser.open = false;
            self.browser.loading = false;
            self.browser.failed = false;
            self.browser.action = None;
            self.browser.show(None);
        }
        self.browser.agent_activity = false;
    }

    pub fn refresh_official(&mut self) {
        if self.connected {
            self.call(Request::Official, "official.list", json!({}));
        }
    }

    /// O agente usou o navegador em segundo plano: atualiza estado sem roubar foco nem sobrescrever preferência.
    pub(super) fn on_browser_action(&mut self, action: &str) {
        if self.browser.dismissed || !self.browser_live() {
            return;
        }
        self.browser.open = true;
        self.browser.action = action_label(action);
        self.browser.failed = false;
        self.browser.loading = self.browser.shot.is_none();
        if !self.browser.watching {
            self.browser.agent_activity = true;
        }
    }

    pub(crate) fn on_browser_frame(&mut self, shot: Shot) -> bool {
        if !self.browser.open || !self.browser.watching {
            return false;
        }
        self.browser.loading = false;
        self.browser.failed = false;
        self.browser.show(Some(shot));
        true
    }

    /// `open`, `back`, `forward` ou `reload`.
    pub fn browser_navigate(&mut self, action: &str, url: &str) {
        if action == "open" {
            self.browser.url = url.to_owned();
            self.browser.loading = true;
        }
        self.browser.failed = false;
        self.browser.login_error = None;
        self.browser.action = None;
        let params = json!({"action": action, "url": url, "guest": self.browser.guest});
        self.call(Request::Other, "browser.navigate", params);
    }

    /// Pede à página o tamanho do painel quando o quadro recebido tem outro.
    pub fn fit_browser(&mut self, width: f32, height: f32) {
        let want = (width.round() as u32, height.round() as u32);
        let Some(shot) = &self.browser.shot else {
            return;
        };
        let current = (shot.width, shot.height);
        if want.0 < 320 || want.1 < 240 || self.browser.viewport_asked == Some(want) {
            return;
        }
        if (want.0 as f32, want.1 as f32) != current {
            self.browser.viewport_asked = Some(want);
            let params = json!({"width": want.0, "height": want.1});
            self.call(Request::Other, "browser.viewport", params);
        }
    }

    pub fn browser_input(&mut self, message: Value) {
        self.call(Request::Other, "browser.input", message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_frame_decodes_jpeg_and_keeps_css_dimensions() {
        let mut data = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut data)
            .encode(&[255, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        let shot = Shot::decode(&json!({
            "data": BASE64.encode(data), "width": 1280, "height": 720
        }))
        .unwrap();
        assert_eq!((shot.width, shot.height), (1280., 720.));
        assert!(Shot::decode(&json!({"data":"!"})).is_none());
    }
}
