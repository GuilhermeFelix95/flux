use std::{
    collections::{HashMap, HashSet},
    fs::{self, DirBuilder, File},
    io::{Read, Seek, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use flux_protocol::{ChatAttachment, MAX_CHAT_ATTACHMENT_BYTES, MAX_CHAT_ATTACHMENTS};
use tempfile::NamedTempFile;

use super::{Daemon, random, wire};

pub(super) const CHUNK_BYTES: usize = 32 * 1024;
const TTL: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(super) struct Uploads(HashMap<String, Upload>);

struct Upload {
    device: String,
    thread: String,
    name: String,
    kind: &'static str,
    mime: &'static str,
    extension: String,
    size: u64,
    written: u64,
    expires: Instant,
    file: File,
}

impl Uploads {
    pub(super) fn expire(&mut self) {
        self.0.retain(|_, upload| upload.expires > Instant::now());
    }

    pub(super) fn revoke(&mut self, device: &str) {
        self.0.retain(|_, upload| upload.device != device);
    }

    pub(super) fn begin(
        &mut self,
        daemon: &Daemon,
        device: &str,
        thread: &str,
        name: String,
        size: u64,
    ) -> Result<String> {
        ensure!(
            (1..=MAX_CHAT_ATTACHMENT_BYTES).contains(&size),
            "invalid_attachment"
        );
        ensure!(
            !name.trim().is_empty()
                && name.len() <= 255
                && name.trim() == name
                && !name
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '/' | '\\' | '[' | ']' | '<' | '>')),
            "invalid_attachment"
        );
        let extension = Path::new(&name)
            .extension()
            .and_then(|ext| ext.to_str())
            .context("invalid_attachment")?
            .to_ascii_lowercase();
        let (kind, mime) = match extension.as_str() {
            "png" => ("image", "image/png"),
            "jpg" | "jpeg" => ("image", "image/jpeg"),
            "webp" => ("image", "image/webp"),
            "gif" => ("image", "image/gif"),
            "pdf" => ("file", "application/pdf"),
            "txt" | "md" => ("file", "text/plain"),
            "csv" => ("file", "text/csv"),
            "json" => ("file", "application/json"),
            _ => anyhow::bail!("invalid_attachment"),
        };
        ensure!(
            self.0
                .values()
                .filter(|upload| upload.device == device)
                .count()
                < MAX_CHAT_ATTACHMENTS,
            "attachment_limit"
        );
        let file = tempfile::tempfile_in(attachment_root(daemon)?)?;
        let id = wire::encode(random::<16>());
        self.0.insert(
            id.clone(),
            Upload {
                device: device.to_owned(),
                thread: thread.to_owned(),
                name,
                kind,
                mime,
                extension,
                size,
                written: 0,
                expires: Instant::now() + TTL,
                file,
            },
        );
        Ok(id)
    }

    pub(super) fn append(
        &mut self,
        device: &str,
        thread: &str,
        id: &str,
        offset: u64,
        data: &str,
    ) -> Result<u64> {
        let upload = self
            .0
            .get_mut(id)
            .filter(|item| item.device == device && item.thread == thread)
            .context("invalid_attachment")?;
        ensure!(
            offset == upload.written && data.len() <= (CHUNK_BYTES * 4).div_ceil(3),
            "invalid_attachment"
        );
        let bytes = wire::decode(data)
            .ok()
            .filter(|bytes| !bytes.is_empty() && bytes.len() <= CHUNK_BYTES)
            .context("invalid_attachment")?;
        let end = offset + bytes.len() as u64;
        ensure!(end <= upload.size, "invalid_attachment");
        if let Err(error) = upload.file.write_all(&bytes) {
            self.0.remove(id);
            return Err(error.into());
        }
        upload.written = end;
        upload.expires = Instant::now() + TTL;
        Ok(end)
    }

    pub(super) fn discard(&mut self, device: &str, thread: &str, id: &str) {
        if self
            .0
            .get(id)
            .is_some_and(|item| item.device == device && item.thread == thread)
        {
            self.0.remove(id);
        }
    }

    pub(super) fn materialize(
        &mut self,
        daemon: &Daemon,
        device: &str,
        thread: &str,
        ids: &[String],
    ) -> Result<Vec<(ChatAttachment, NamedTempFile)>> {
        ensure!(ids.len() <= MAX_CHAT_ATTACHMENTS, "attachment_limit");
        ensure!(
            ids.iter().collect::<HashSet<_>>().len() == ids.len(),
            "invalid_attachment"
        );
        for id in ids {
            ensure!(
                self.0.get(id).is_some_and(|item| item.device == device
                    && item.thread == thread
                    && item.written == item.size),
                "invalid_attachment"
            );
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        ensure!(
            !thread.is_empty()
                && thread
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
            "inactive_chat"
        );
        let directory = attachment_root(daemon)?.join(thread);
        private_directory(&directory)?;
        let mut files = Vec::with_capacity(ids.len());
        for id in ids {
            let mut upload = self.0.remove(id).context("invalid_attachment")?;
            upload.file.rewind()?;
            let mut bytes = Vec::with_capacity(upload.size as usize);
            upload.file.read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() as u64 == upload.size && matches_type(upload.mime, &bytes),
                "invalid_attachment"
            );
            let mut file = tempfile::Builder::new()
                .prefix("mobile_")
                .suffix(&format!(".{}", upload.extension))
                .tempfile_in(&directory)?;
            file.write_all(&bytes)?;
            file.as_file().sync_data()?;
            files.push((
                ChatAttachment {
                    id: format!("mobile_{id}"),
                    label: upload.name,
                    kind: upload.kind.to_owned(),
                    path: file
                        .path()
                        .to_str()
                        .context("invalid_attachment")?
                        .to_owned(),
                    mime_type: upload.mime.to_owned(),
                    size_bytes: upload.size,
                },
                file,
            ));
        }
        Ok(files)
    }
}

fn attachment_root(daemon: &Daemon) -> Result<PathBuf> {
    let state = daemon
        .paths
        .scrollback
        .parent()
        .context("Missing Flux state directory")?;
    fs::create_dir_all(state)?;
    let root = state.canonicalize()?.join("mobile-attachments");
    private_directory(&root)?;
    Ok(root)
}

fn private_directory(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "invalid_attachment"
    );
    Ok(())
}

fn matches_type(mime: &str, bytes: &[u8]) -> bool {
    use image::ImageFormat;
    match mime {
        "image/png" => valid_image(bytes, ImageFormat::Png),
        "image/jpeg" => valid_image(bytes, ImageFormat::Jpeg),
        "image/webp" => valid_image(bytes, ImageFormat::WebP),
        "image/gif" => valid_image(bytes, ImageFormat::Gif),
        "application/pdf" => valid_pdf(bytes),
        "application/json" => {
            std::str::from_utf8(bytes).is_ok()
                && serde_json::from_slice::<serde::de::IgnoredAny>(bytes).is_ok()
        }
        "text/plain" | "text/csv" => std::str::from_utf8(bytes).is_ok_and(|text| {
            text.chars()
                .all(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t'))
        }),
        _ => false,
    }
}

fn valid_image(bytes: &[u8], format: image::ImageFormat) -> bool {
    if image::guess_format(bytes).ok() != Some(format) {
        return false;
    }
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().is_ok()
}

fn valid_pdf(bytes: &[u8]) -> bool {
    let bytes = bytes.trim_ascii_end();
    let (Some(version), Some(body)) = (bytes.get(..8), bytes.strip_suffix(b"%%EOF")) else {
        return false;
    };
    if version != b"%PDF-2.0"
        && !(version.starts_with(b"%PDF-1.") && (b'0'..=b'7').contains(&version[7]))
    {
        return false;
    }
    let Some(start) = body
        .windows(b"startxref".len())
        .rposition(|part| part == b"startxref")
    else {
        return false;
    };
    let offset = std::str::from_utf8(body[start + b"startxref".len()..].trim_ascii())
        .ok()
        .and_then(|offset| offset.parse::<usize>().ok());
    offset.is_some_and(|offset| {
        (8..start).contains(&offset)
            && (body[offset..].starts_with(b"xref") || body[offset].is_ascii_digit())
    })
}
