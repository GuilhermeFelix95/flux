//! Estado do painel Navegador: o último quadro da tela e o que o agente fez.

use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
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
    pub(super) fn decode(params: &Value) -> Option<Self> {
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
    pub dismissed: bool,
    /// Pede ao Shell para abrir o painel direito no modo Navegador.
    pub panel_requested: bool,
    /// Pede ao Shell para fechar o painel direito se estiver no modo Navegador.
    pub close_requested: bool,
    pub shot: Option<Shot>,
    pub loading: bool,
    pub failed: bool,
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
        "open" => "Agente: abriu a página",
        "click" | "dblclick" => "Agente: clicou na página",
        "fill" | "type" => "Agente: preencheu um campo",
        "press" => "Agente: apertou uma tecla",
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
        self.browser.close_requested = false;
        if !self.browser.open {
            self.browser.open = true;
            self.call(Request::Other, "browser.watch", json!({}));
        }
    }

    #[cfg(test)]
    pub fn close_browser(&mut self) {
        if self.browser.open {
            self.browser.dismissed = true;
            self.browser.open = false;
            self.browser.loading = false;
            self.browser.failed = false;
            self.browser.action = None;
            self.browser.show(None);
            self.call(Request::Other, "browser.unwatch", json!({}));
        }
        self.browser.panel_requested = false;
        self.browser.close_requested = true;
    }

    /// Para apenas a transmissão ao vivo quando o motor Chrome fica indisponível,
    /// mantendo o painel direito aberto para mostrar o aviso e ação para Configurações.
    pub(super) fn stop_browser_stream(&mut self) {
        if self.browser.open {
            self.browser.open = false;
            self.browser.loading = false;
            self.browser.failed = false;
            self.browser.action = None;
            self.browser.show(None);
            self.call(Request::Other, "browser.unwatch", json!({}));
        }
    }

    pub fn refresh_official(&mut self) {
        if self.connected {
            self.call(Request::Official, "official.list", json!({}));
        }
    }

    /// O agente usou o navegador: abre o painel.
    pub(super) fn on_browser_action(&mut self, action: &str) {
        if self.browser.dismissed || !self.browser_live() {
            return;
        }
        self.open_browser();
        self.browser.action = action_label(action);
        self.browser.failed = false;
        self.browser.loading = self.browser.shot.is_none();
    }

    pub(super) fn on_browser_frame(&mut self, shot: Shot) -> bool {
        if !self.browser.open {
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
        self.browser.action = None;
        let params = json!({"action": action, "url": url});
        self.call(Request::Other, "browser.navigate", params);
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
