//! Visual que o agente desenha na resposta: um SVG vira imagem para mostrar, copiar e baixar.

use std::{
    collections::HashMap,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, LazyLock, Mutex, MutexGuard},
};

use gpui_kit::{Image, ImageFormat};
use resvg::{tiny_skia, usvg};

/// Maior lado do PNG gerado, para um SVG exagerado não esgotar a memória.
const MAX_SIDE: f32 = 4096.;

static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = usvg::fontdb::Database::new();
    fonts.load_system_fonts();
    Arc::new(fonts)
});

/// O que o agente mandou, ainda sem desenhar.
#[derive(Debug, PartialEq)]
pub struct Drawing {
    pub title: String,
    pub svg: String,
}

#[derive(Clone)]
pub enum Lookup {
    /// Ninguém pediu ainda: quem recebe isto deve desenhar e chamar [`store`].
    Missing,
    Pending,
    /// `None` quando o SVG não pode ser desenhado.
    Ready(Option<Arc<Visual>>),
}

/// Imagens já feitas; `None` enquanto uma está sendo desenhada.
type Cache = HashMap<String, Option<Option<Arc<Visual>>>>;

const CACHED_DRAWINGS: usize = 64;

static DRAWN: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

fn drawn() -> MutexGuard<'static, Cache> {
    DRAWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Estado do desenho; quem recebe `Missing` passa a ser o responsável por ele.
pub fn lookup(drawing: &Drawing) -> Lookup {
    let mut cache = drawn();
    match cache.get(&drawing.svg) {
        Some(Some(done)) => Lookup::Ready(done.clone()),
        Some(None) => Lookup::Pending,
        None => {
            if cache.len() >= CACHED_DRAWINGS {
                cache.retain(|_, done| done.is_none());
            }
            cache.insert(drawing.svg.clone(), None);
            Lookup::Missing
        }
    }
}

pub fn store(svg: String, visual: Option<Visual>) {
    drawn().insert(svg, Some(visual.map(Arc::new)));
}

#[derive(Debug, PartialEq)]
pub struct Visual {
    pub title: String,
    pub svg: String,
    /// PNG no dobro do tamanho do desenho, o mesmo que se copia.
    pub png: Arc<Image>,
    pub width: f32,
    pub height: f32,
}

/// `None` quando o SVG não pode ser desenhado.
pub fn render(title: &str, svg: &str) -> Option<Visual> {
    let options = usvg::Options {
        fontdb: FONTS.clone(),
        // O código vem do modelo: nada de ler arquivos do computador por `<image href>`.
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            ..Default::default()
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(svg, &options).ok()?;
    let size = tree.size();
    let scale = 2f32.min(MAX_SIDE / size.width().max(size.height()));
    let mut pixmap = tiny_skia::Pixmap::new(
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    )?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(Visual {
        title: title.to_owned(),
        svg: svg.to_owned(),
        png: Arc::new(Image::from_bytes(
            ImageFormat::Png,
            pixmap.encode_png().ok()?,
        )),
        width: size.width(),
        height: size.height(),
    })
}

/// Nome de arquivo tirado do título.
pub fn file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    let name = name.trim_matches('-');
    format!("{}.svg", if name.is_empty() { "visual" } else { name })
}

pub fn downloads_dir() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let downloads = home.join("Downloads");
    if downloads.is_dir() { downloads } else { home }
}

/// No Wayland a área de transferência do GPUI só entrega texto: a imagem vai pelo `wl-copy`.
pub fn copy_on_wayland(png: &[u8]) -> std::io::Result<()> {
    let mut child = Command::new("wl-copy")
        .args(["--type", "image/png"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("wl-copy"))?
        .write_all(png)?;
    match child.wait()?.success() {
        true => Ok(()),
        false => Err(std::io::Error::other("wl-copy")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_an_svg_at_twice_its_size_and_rejects_garbage() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="#000"/><image href="/etc/hostname" width="4" height="4"/></svg>"##;
        let visual = render("Fluxo de login", svg).unwrap();
        assert_eq!((visual.width, visual.height), (40., 20.));
        assert!(visual.png.bytes.starts_with(b"\x89PNG"));
        assert_eq!(&visual.png.bytes[16..24], [0, 0, 0, 80, 0, 0, 0, 40]);
        assert_eq!(file_name(&visual.title), "Fluxo-de-login.svg");
        assert!(render("x", "isto não é um desenho").is_none());
    }

    #[test]
    fn a_drawing_is_made_only_once() {
        let drawing = Drawing {
            title: "x".into(),
            svg: "<svg id=\"uma-vez\"/>".into(),
        };
        assert!(matches!(lookup(&drawing), Lookup::Missing));
        assert!(matches!(lookup(&drawing), Lookup::Pending));
        store(drawing.svg.clone(), None);
        assert!(matches!(lookup(&drawing), Lookup::Ready(None)));
    }
}
