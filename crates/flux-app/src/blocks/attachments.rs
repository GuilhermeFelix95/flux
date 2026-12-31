//! Anexos do chat: prints colados (`Ctrl+V`), arquivos anexados, tira de preview e lightbox.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use flux_protocol::{ChatAttachment, MAX_CHAT_ATTACHMENT_BYTES, MAX_CHAT_ATTACHMENTS, tr, trf};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{components::icon, shell::Shell, theme::Theme};

/// Cor de destaque suave (ciano/azul) para chips inline `[Imagem N]`.
pub fn image_chip_color(theme: Theme) -> u32 {
    if theme.dark { 0x38bdf8 } else { 0x0284c7 }
}

/// Diretório local onde prints colados ficam salvos por thread:
/// `<XDG_STATE_HOME ou ~/.local/state>/flux/attachments/<thread_id>`.
pub fn attachments_dir(thread_id: &str) -> PathBuf {
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(env::temp_dir);
    let safe_thread: String = thread_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let folder = if safe_thread.is_empty() {
        "default"
    } else {
        &safe_thread
    };
    base.join("flux").join("attachments").join(folder)
}

fn new_attachment_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("att_{nanos:x}")
}

/// Próximo número sequencial de imagem (`1`, `2`, `3`...) reiniciando a cada mensagem.
pub fn next_image_number(existing: &[ChatAttachment]) -> usize {
    let max_seen = existing
        .iter()
        .filter(|a| a.kind == "image")
        .filter_map(|a| a.label.strip_prefix("Imagem ")?.parse::<usize>().ok())
        .max()
        .unwrap_or(0);
    max_seen + 1
}

/// Salva uma imagem colada da área de transferência com permissão `0600` no Unix.
pub fn save_clipboard_image(
    thread_id: &str,
    bytes: &[u8],
    ext: &str,
    mime: &str,
    label: String,
) -> Result<ChatAttachment, String> {
    if bytes.len() as u64 > MAX_CHAT_ATTACHMENT_BYTES {
        return Err(tr!(
            "A imagem excede o limite de 20 MiB.",
            "The image exceeds the 20 MiB limit."
        )
        .into());
    }
    let dir = attachments_dir(thread_id);
    fs::create_dir_all(&dir).map_err(|e| {
        trf!(
            "Falha ao criar pasta de anexos: {}",
            "Failed to create attachments folder: {}",
            e
        )
    })?;
    let id = new_attachment_id();
    let clean_ext = ext.trim_start_matches('.');
    let file_ext = if clean_ext.is_empty() {
        "png"
    } else {
        clean_ext
    };
    let path = dir.join(format!("{id}.{file_ext}"));
    fs::write(&path, bytes).map_err(|e| {
        trf!(
            "Falha ao salvar print: {}",
            "Failed to save screenshot: {}",
            e
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(ChatAttachment {
        id,
        label,
        kind: "image".into(),
        path: path.to_string_lossy().into_owned(),
        mime_type: mime.to_owned(),
        size_bytes: bytes.len() as u64,
    })
}

/// Detecta tipo (`"image"` ou `"file"`) e MIME type a partir da extensão do arquivo.
pub fn detect_kind_and_mime(path: &Path) -> (&'static str, &'static str) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => ("image", "image/png"),
        "jpg" | "jpeg" => ("image", "image/jpeg"),
        "webp" => ("image", "image/webp"),
        "gif" => ("image", "image/gif"),
        "bmp" => ("image", "image/bmp"),
        "pdf" => ("file", "application/pdf"),
        "txt" | "log" | "md" => ("file", "text/plain"),
        "json" => ("file", "application/json"),
        "toml" => ("file", "application/toml"),
        "yaml" | "yml" => ("file", "application/yaml"),
        "csv" => ("file", "text/csv"),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "java" | "c" | "cpp" | "h" | "sh"
        | "html" | "css" | "sql" | "xml" => ("file", "text/plain"),
        "zip" => ("file", "application/zip"),
        _ => ("file", "application/octet-stream"),
    }
}

/// Constrói um `ChatAttachment` a partir de um arquivo do disco, validando limites.
pub fn from_file_path(path: &Path, existing: &[ChatAttachment]) -> Result<ChatAttachment, String> {
    if existing.len() >= MAX_CHAT_ATTACHMENTS {
        return Err(trf!(
            "Limite de {} anexos por mensagem atingido.",
            "Limit of {} attachments per message reached.",
            MAX_CHAT_ATTACHMENTS
        ));
    }
    let meta = fs::metadata(path)
        .map_err(|e| trf!("Arquivo inacessível: {}", "File inaccessible: {}", e))?;
    if !meta.is_file() {
        return Err(tr!(
            "Apenas arquivos regulares podem ser anexados.",
            "Only regular files can be attached."
        )
        .into());
    }
    let size_bytes = meta.len();
    if size_bytes > MAX_CHAT_ATTACHMENT_BYTES {
        return Err(tr!(
            "O arquivo excede o limite de 20 MiB.",
            "The file exceeds the 20 MiB limit."
        )
        .into());
    }
    let (kind, mime_type) = detect_kind_and_mime(path);
    let label = if kind == "image" {
        format!("Imagem {}", next_image_number(existing))
    } else {
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(tr!("arquivo", "file"))
            .to_owned()
    };
    Ok(ChatAttachment {
        id: new_attachment_id(),
        label,
        kind: kind.into(),
        path: path.to_string_lossy().into_owned(),
        mime_type: mime_type.into(),
        size_bytes,
    })
}

pub(crate) fn local_image_path(target: &str) -> Option<PathBuf> {
    // A extensão vem antes do `Url::parse`, que é caro e roda em todo link do texto.
    if detect_kind_and_mime(Path::new(target)).0 != "image" {
        return None;
    }
    let path = Path::new(target);
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        url::Url::parse(target).ok()?.to_file_path().ok()?
    };
    (detect_kind_and_mime(&path).0 == "image").then_some(path)
}

/// Referência a uma imagem a partir do início de `text`: `[rótulo](caminho)`, `` `caminho` ``
/// ou o caminho solto. Devolve os bytes consumidos, o texto que fica e o arquivo.
fn image_ref(text: &str, exists: &impl Fn(&Path) -> bool) -> Option<(usize, String, PathBuf)> {
    let found = |target: &str| {
        let target = target.trim_start_matches('<').trim_end_matches('>');
        local_image_path(target).filter(|path| exists(path))
    };
    // Um rótulo que só repete o nome do arquivo não acrescenta nada ao lado da miniatura.
    let words = |label: &str, path: &Path| {
        let file = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if label.is_empty() || label.contains(file) {
            String::new()
        } else {
            label.to_owned()
        }
    };
    let link = text.strip_prefix('!').unwrap_or(text);
    if let Some(rest) = link.strip_prefix('[') {
        let (label, rest) = rest.split_once("](")?;
        let (target, _) = rest.split_once(')')?;
        let path = found(target)?;
        let used = text.len() - rest.len() + target.len() + 1;
        return Some((used, words(label, &path), path));
    }
    if let Some(rest) = text.strip_prefix('`') {
        let (code, _) = rest.split_once('`')?;
        return Some((code.len() + 2, String::new(), found(code)?));
    }
    if text.starts_with('/') || text.starts_with("file://") {
        let end = text
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | ','))
            .unwrap_or(text.len());
        let target = text[..end].trim_end_matches(['.', ':', ';']);
        return Some((target.len(), String::new(), found(target)?));
    }
    None
}

/// `is_file` com memória curta: a conversa é redesenhada muitas vezes por segundo.
pub(crate) fn is_file_cached(path: &Path) -> bool {
    static SEEN: LazyLock<Mutex<HashMap<PathBuf, (bool, Instant)>>> = LazyLock::new(Mutex::default);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((found, at)) = seen.get(path)
        && at.elapsed() < Duration::from_secs(2)
    {
        return *found;
    }
    if seen.len() >= 512 {
        seen.clear();
    }
    let found = path.is_file();
    seen.insert(path.to_owned(), (found, Instant::now()));
    found
}

/// Extensões que `detect_kind_and_mime` trata como imagem. Toda referência a imagem
/// contém uma delas, então a linha sem nenhuma não precisa ser analisada.
const IMAGE_EXTENSIONS: [&[u8]; 6] = [b".png", b".jpg", b".jpeg", b".webp", b".gif", b".bmp"];

fn may_hold_image(line: &str) -> bool {
    let bytes = line.as_bytes();
    bytes.iter().enumerate().any(|(i, &byte)| {
        byte == b'.'
            && IMAGE_EXTENSIONS.iter().any(|ext| {
                bytes
                    .get(i..i + ext.len())
                    .is_some_and(|found| found.eq_ignore_ascii_case(ext))
            })
    })
}

/// Troca nomes de imagens locais no texto do agente por miniaturas ao fim de cada bloco.
/// Guarda o que já foi processado: num texto que cresce, só as linhas novas são analisadas.
#[derive(Clone, Default)]
pub(crate) struct Thumbnails {
    out: String,
    pending: Vec<PathBuf>,
    fenced: bool,
    /// Bytes do texto já processados (sempre até um fim de linha).
    consumed: usize,
}

impl Thumbnails {
    fn feed_line(&mut self, line: &str, exists: &impl Fn(&Path) -> bool) {
        let fence = line.trim_start().starts_with("```");
        self.fenced ^= fence;
        if self.fenced || fence {
            self.out.push_str(line);
            return;
        }
        if line.trim().is_empty() {
            self.flush();
            self.out.push_str(line);
            return;
        }
        // Sem extensão de imagem a linha não tem referência: passa inteira, sem varrer.
        if !may_hold_image(line) {
            self.out.push_str(line);
            return;
        }
        let mut at = 0;
        let mut previous = ' ';
        while at < line.len() {
            // Copia de uma vez o trecho até a próxima posição que pode começar uma referência.
            // `image_ref` só dá certo com `[`, `!`, `` ` ``, `/` ou `file://`.
            let mut run_end = at;
            let mut before = previous;
            let mut candidate = None;
            for (i, c) in line[at..].char_indices() {
                let starts = match c {
                    '[' | '!' | '`' => true,
                    '/' | 'f' => before.is_whitespace() || before == '(',
                    _ => false,
                };
                if starts {
                    candidate = Some(c);
                    break;
                }
                before = c;
                run_end = at + i + c.len_utf8();
            }
            self.out.push_str(&line[at..run_end]);
            at = run_end;
            let Some(next) = candidate else { break };
            match image_ref(&line[at..], exists) {
                Some((used, label, path)) => {
                    self.out.push_str(&label);
                    if !self.pending.contains(&path) {
                        self.pending.push(path);
                    }
                    at += used;
                    previous = 'x';
                }
                // Código que não é imagem passa inteiro.
                None if next == '`' => {
                    let end = line[at + 1..].find('`').map_or(line.len(), |i| at + i + 2);
                    self.out.push_str(&line[at..end]);
                    at = end;
                    previous = '`';
                }
                None => {
                    self.out.push(next);
                    at += next.len_utf8();
                    previous = next;
                }
            }
        }
    }

    fn flush(&mut self) {
        for path in self.pending.drain(..) {
            self.out.push_str(&format!("\n![](<{}>)\n", path.display()));
        }
    }

    /// Saída completa do que foi processado até aqui, sem alterar o estado.
    fn finish(&self) -> String {
        let mut out = self.out.clone();
        if !self.pending.is_empty() {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            for path in &self.pending {
                out.push_str(&format!("\n![](<{}>)\n", path.display()));
            }
        }
        // Parênteses que só envolviam o nome do arquivo.
        out.replace(" ()", "")
    }

    /// Processa o que o texto acrescentou desde a última chamada e devolve a saída inteira.
    /// O texto precisa começar com o que já foi processado.
    pub(crate) fn advance(&mut self, text: &str, exists: &impl Fn(&Path) -> bool) -> String {
        let rest = &text[self.consumed..];
        let complete = rest.rfind('\n').map_or(0, |i| i + 1);
        for line in rest[..complete].split_inclusive('\n') {
            self.feed_line(line, exists);
        }
        self.consumed += complete;
        // A última linha pode estar pela metade: só entra na saída, não no estado.
        let mut view = self.clone();
        for line in rest[complete..].split_inclusive('\n') {
            view.feed_line(line, exists);
        }
        view.finish()
    }
}

/// `thumbnail_images` com o estado guardado por bloco: a conversa é redesenhada a cada
/// movimento do mouse, e durante a resposta o texto só cresce no fim.
#[cfg(test)]
fn thumbnail_images(text: &str, exists: impl Fn(&Path) -> bool) -> String {
    Thumbnails::default().advance(text, &exists)
}

pub(crate) fn thumbnail_images_cached(key: &str, text: &str) -> String {
    static CACHE: LazyLock<Mutex<HashMap<String, (String, Thumbnails)>>> =
        LazyLock::new(Mutex::default);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 64 && !cache.contains_key(key) {
        cache.clear();
    }
    let entry = cache.entry(key.to_owned()).or_default();
    if !text.starts_with(entry.0.as_str()) {
        *entry = (String::new(), Thumbnails::default());
    }
    let output = entry.1.advance(text, &is_file_cached);
    entry.0.clear();
    entry.0.push_str(text);
    output
}

/// Formata tamanho de arquivo de forma compacta (`850 B`, `240 KB`, `3.2 MB`).
pub fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round() as u64)
    } else {
        format!("{bytes} B")
    }
}

fn ext_upper(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or(tr!("ARQ", "FILE"))
        .to_ascii_uppercase()
}

/// Tira de anexos acima do composer (ou compacta dentro do balão do usuário).
pub fn attachment_strip(
    items: &[ChatAttachment],
    thread_id: &str,
    removable: bool,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> Option<AnyElement> {
    if items.is_empty() {
        return None;
    }
    let row_items: Vec<AnyElement> = items
        .iter()
        .map(|item| {
            let att_id = item.id.clone();
            let tid = thread_id.to_owned();
            let preview_att = item.clone();
            if item.kind == "image" {
                let mut card =
                    div()
                        .id(SharedString::from(format!(
                            "att-thumb-{}-{}-{}",
                            if removable { "draft" } else { "sent" },
                            thread_id,
                            item.id
                        )))
                        .relative()
                        .flex_none()
                        .w(px(if removable { 56. } else { 282. }))
                        .max_w_full()
                        .h(px(if removable { 56. } else { 172. }))
                        .rounded(px(crate::theme::radius::MD))
                        .overflow_hidden()
                        .bg(rgb(theme.pane))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .cursor_pointer()
                        .hover(|s| s.border_color(rgb(theme.acc)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.preview_attachment = Some(preview_att.clone());
                            cx.notify();
                        }))
                        .child(img(PathBuf::from(&item.path)).size_full().object_fit(
                            if removable {
                                ObjectFit::Cover
                            } else {
                                ObjectFit::Contain
                            },
                        ))
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .px(px(4.))
                                .py(px(1.))
                                .bg(rgba(crate::theme::fixed::SCRIM))
                                .text_size(px(9.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(crate::theme::fixed::ON_SCRIM))
                                .truncate()
                                .child(item.label.clone()),
                        );
                if removable {
                    card = card.child(
                        div()
                            .id(SharedString::from(format!("att-rm-{tid}-{att_id}")))
                            .absolute()
                            .top(px(2.))
                            .right(px(2.))
                            .w(px(16.))
                            .h(px(16.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgba(crate::theme::fixed::SCRIM_STRONG))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(theme.bad)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.remove_attachment(&tid, &att_id, window, cx);
                            }))
                            .child(icon("x", 10., 0xffffff)),
                    );
                }
                card.into_any_element()
            } else {
                let meta = format!(
                    "{} · {}",
                    ext_upper(&item.path),
                    format_file_size(item.size_bytes)
                );
                let mut card = div()
                    .id(SharedString::from(format!(
                        "att-file-{}-{}-{}",
                        if removable { "draft" } else { "sent" },
                        thread_id,
                        item.id
                    )))
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .h(px(56.))
                    .max_w(px(190.))
                    .px(px(10.))
                    .rounded(px(crate::theme::radius::MD))
                    .bg(rgb(theme.pane))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .w(px(28.))
                            .h(px(28.))
                            .rounded(px(crate::theme::radius::MD))
                            .bg(rgb(theme.raise))
                            .child(icon("file", 14., theme.mut_)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme.fg))
                                    .truncate()
                                    .child(item.label.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(theme.mut_))
                                    .truncate()
                                    .child(meta),
                            ),
                    );
                if removable {
                    card = card.child(
                        div()
                            .id(SharedString::from(format!("att-rm-{tid}-{att_id}")))
                            .absolute()
                            .top(px(3.))
                            .right(px(3.))
                            .w(px(16.))
                            .h(px(16.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgba(crate::theme::fixed::SCRIM))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(theme.bad)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.remove_attachment(&tid, &att_id, window, cx);
                            }))
                            .child(icon("x", 10., 0xffffff)),
                    );
                }
                card.into_any_element()
            }
        })
        .collect();
    Some(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .px(px(4.))
            .pt(px(2.))
            .pb(px(4.))
            .children(row_items)
            .into_any_element(),
    )
}

/// Overlay escuro em tela inteira para visualizar imagem anexada em destaque.
pub fn lightbox_overlay(att: &ChatAttachment, theme: Theme, cx: &mut Context<Shell>) -> AnyElement {
    let subtitle = format_file_size(att.size_bytes);
    div()
        .id("attachment-lightbox")
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.))
        .p(px(24.))
        .bg(rgba(crate::theme::fixed::SCRIM_STRONG))
        .on_click(cx.listener(|this, _, _, cx| {
            this.preview_attachment = None;
            cx.notify();
        }))
        .child(
            div()
                .id("attachment-lightbox-header")
                .flex()
                .items_center()
                .justify_between()
                .w_full()
                .max_w(px(960.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(crate::theme::radius::LG))
                .bg(rgb(theme.pane))
                .border_1()
                .border_color(rgb(theme.line))
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon("image", 14., image_chip_color(theme)))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.fg))
                                .child(att.label.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme.mut_))
                                .child(subtitle),
                        ),
                )
                .child(
                    div()
                        .id("attachment-lightbox-close")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(24.))
                        .h(px(24.))
                        .rounded(px(crate::theme::radius::MD))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(theme.hover)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.preview_attachment = None;
                            cx.notify();
                        }))
                        .child(icon("x", 14., theme.mut_)),
                ),
        )
        .child(
            div()
                .id("attachment-lightbox-frame")
                .flex()
                .items_center()
                .justify_center()
                .w_full()
                .flex_1()
                .min_h_0()
                .rounded(px(crate::theme::radius::LG))
                .overflow_hidden()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    img(PathBuf::from(&att.path))
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn image_names_become_thumbnails() {
        let run = |text: &str| thumbnail_images(text, |_| true);
        assert_eq!(
            run("Veja a [captura](/tmp/a.png) do card."),
            "Veja a captura do card.\n\n![](</tmp/a.png>)\n"
        );
        assert_eq!(
            run("Salvei em `/tmp/a.png`.\n\nFim"),
            "Salvei em .\n\n![](</tmp/a.png>)\n\nFim"
        );
        assert_eq!(run("![](/tmp/a.png)"), "\n![](</tmp/a.png>)\n");
        let untouched = "`cargo test` em [docs](https://x.dev/a.png)\n```\n/tmp/a.png\n```\n";
        assert_eq!(run(untouched), untouched);
        let missing = "Gerar /tmp/nao-existe.png";
        assert_eq!(thumbnail_images(missing, |_| false), missing);
    }

    fn img_att(label: &str) -> ChatAttachment {
        ChatAttachment {
            id: label.into(),
            label: label.into(),
            kind: "image".into(),
            path: "/tmp/a.png".into(),
            mime_type: "image/png".into(),
            size_bytes: 128,
        }
    }

    #[core::prelude::v1::test]
    fn sequential_image_numbering_and_reset() {
        assert_eq!(next_image_number(&[]), 1);
        let one = vec![img_att("Imagem 1")];
        assert_eq!(next_image_number(&one), 2);
        let two = vec![img_att("Imagem 1"), img_att("Imagem 2")];
        assert_eq!(next_image_number(&two), 3);
        // Ao limpar a tira (nova mensagem), reinicia em 1.
        assert_eq!(next_image_number(&[]), 1);
    }

    #[core::prelude::v1::test]
    fn detects_kind_and_mime_and_formats_size() {
        assert_eq!(
            detect_kind_and_mime(Path::new("print.PNG")),
            ("image", "image/png")
        );
        assert_eq!(
            detect_kind_and_mime(Path::new("foto.jpg")),
            ("image", "image/jpeg")
        );
        assert_eq!(
            detect_kind_and_mime(Path::new("specs.pdf")),
            ("file", "application/pdf")
        );
        assert_eq!(
            detect_kind_and_mime(Path::new("dados.json")),
            ("file", "application/json")
        );
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2048), "2 KB");
        assert_eq!(format_file_size(2 * 1024 * 1024), "2.0 MB");
    }

    #[core::prelude::v1::test]
    fn enforces_file_count_and_size_limits() {
        let dir = std::env::temp_dir().join(format!("flux_att_test_{}", new_attachment_id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("note.txt");
        fs::write(&file, b"ola mundo").unwrap();

        let att = from_file_path(&file, &[]).unwrap();
        assert_eq!(att.kind, "file");
        assert_eq!(att.label, "note.txt");
        assert_eq!(att.mime_type, "text/plain");
        assert_eq!(att.size_bytes, 9);

        let full: Vec<ChatAttachment> = (0..MAX_CHAT_ATTACHMENTS)
            .map(|i| img_att(&format!("Imagem {}", i + 1)))
            .collect();
        assert!(from_file_path(&file, &full).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod cache_tests {
    use super::{Thumbnails, is_file_cached, thumbnail_images_cached};

    #[test]
    fn cached_thumbnails_follow_the_text_of_each_block() {
        let first = "linha\n";
        assert_eq!(thumbnail_images_cached("bloco-teste", first), first);
        assert_eq!(thumbnail_images_cached("bloco-teste", first), first);
        let second = "linha\noutra linha com ()\n";
        assert_eq!(
            thumbnail_images_cached("bloco-teste", second),
            Thumbnails::default().advance(second, &is_file_cached)
        );
    }
}
