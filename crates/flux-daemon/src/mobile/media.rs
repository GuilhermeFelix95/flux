//! Raster-only views of media already recorded in a conversation. Never resolves Markdown paths.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use resvg::{tiny_skia, usvg};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    ffi::CString,
    fs::File,
    io::{Cursor, Read},
    os::{fd::FromRawFd, unix::ffi::OsStrExt},
    path::Path,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

const MAX_INPUT: usize = 20 * 1024 * 1024;
const MAX_PNG: usize = 4 * 1024 * 1024;
const SIDE: u32 = 2048;
const CHUNK: usize = 32 * 1024;
const MAX_IMAGES: usize = 10;
const CACHE_BYTES: usize = 8 * 1024 * 1024;
const TTL: Duration = Duration::from_secs(300);

#[derive(Clone, Serialize)]
pub(crate) struct Image {
    id: String,
    label: String,
    source: &'static str,
}

// The bridge owns this cache: it is not shared between daemon profiles. Every
// request still checks the device/chat ACL before reaching it.
#[derive(Default)]
pub(super) struct Cache(VecDeque<Cached>);
struct Cached {
    key: (String, String, String),
    bytes: Vec<u8>,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct MetadataCache(VecDeque<Metadata>);
struct Metadata {
    thread: String,
    turn: String,
    revision: (i64, i64),
    images: Vec<Image>,
}
impl MetadataCache {
    pub(crate) fn get(&mut self, db: &Connection, thread: &str, turn: &str) -> Result<Vec<Image>> {
        // Events are append-only; count also detects deletion on rewind. Do not
        // reparse large inline tool images on every unchanged 800ms snapshot.
        let revision = db.query_row("SELECT count(*),COALESCE(max(id),0) FROM agent_events WHERE thread_id=?1 AND turn_id=?2",params![thread,turn],|row| Ok((row.get(0)?,row.get(1)?)))?;
        if let Some(entry) = self.0.iter().find(|entry| {
            entry.thread == thread && entry.turn == turn && entry.revision == revision
        }) {
            return Ok(entry.images.clone());
        }
        let images = images(db, thread, turn)?;
        self.0
            .retain(|entry| entry.thread != thread || entry.turn != turn);
        if self.0.len() >= 64 {
            self.0.pop_front();
        }
        self.0.push_back(Metadata {
            thread: thread.to_owned(),
            turn: turn.to_owned(),
            revision,
            images: images.clone(),
        });
        Ok(images)
    }
}

pub(crate) fn images(db: &Connection, thread: &str, turn: &str) -> Result<Vec<Image>> {
    let mut query = db.prepare(
        "SELECT id, kind, CASE kind WHEN 'visual' THEN json_object('title', json_extract(payload, '$.title'))
         WHEN 'image' THEN '{}'
         WHEN 'tool_call' THEN json_object('title',json_extract(payload,'$.title'),'indices',
             json((SELECT json_group_array(key) FROM json_each(agent_events.payload,'$.content')
              WHERE key<1024 AND json_extract(value,'$.type')='content' AND json_extract(value,'$.content.type')='image')))
         WHEN 'tool_call_update' THEN json_object('title',json_extract(payload,'$.title'),'indices',
             json((SELECT json_group_array(key) FROM json_each(agent_events.payload,'$.content')
              WHERE key<1024 AND json_extract(value,'$.type')='content' AND json_extract(value,'$.content.type')='image')))
         ELSE payload END FROM agent_events
         WHERE thread_id = ?1 AND turn_id = ?2 AND (kind IN ('visual','image') OR
             (kind IN ('attachments','steer') AND EXISTS(SELECT 1 FROM json_each(payload,'$.attachments')
                 WHERE json_extract(value,'$.kind')='image')) OR
             (kind IN ('tool_call','tool_call_update') AND EXISTS(SELECT 1 FROM json_each(payload,'$.content')
                 WHERE key<1024 AND json_extract(value,'$.type')='content' AND json_extract(value,'$.content.type')='image')))
         ORDER BY id LIMIT 10")?;
    let mut rows = query.query(params![thread, turn])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let event: i64 = row.get(0)?;
        let kind: String = row.get(1)?;
        let data: Value = serde_json::from_str(&row.get::<_, String>(2)?)?;
        match kind.as_str() {
            "visual" => result.push(Image {
                id: format!("{event}:0"),
                label: label(data["title"].as_str().unwrap_or("Desenho")),
                source: "visual",
            }),
            "image" => result.push(Image {
                id: format!("{event}:0"),
                label: "Imagem do agente".into(),
                source: "agent",
            }),
            "tool_call" | "tool_call_update" => {
                for index in data["indices"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_u64)
                    .take(MAX_IMAGES)
                {
                    result.push(Image {
                        id: format!("{event}:{index}"),
                        label: label(data["title"].as_str().unwrap_or("Imagem de ferramenta")),
                        source: "tool",
                    });
                }
            }
            _ => {
                for (index, file) in data["attachments"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .take(MAX_IMAGES)
                {
                    if file["kind"] == "image" {
                        result.push(Image {
                            id: format!("{event}:{index}"),
                            label: label(file["label"].as_str().unwrap_or("Imagem")),
                            source: "attachment",
                        });
                    }
                }
            }
        }
        result.truncate(MAX_IMAGES);
        if result.len() == MAX_IMAGES {
            break;
        }
    }
    Ok(result)
}

fn label(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(256).collect()
}

impl Cache {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
    pub(super) fn expire(&mut self) {
        self.0.retain(|entry| entry.expires > Instant::now());
    }

    pub(super) fn read(
        &mut self,
        db: &Connection,
        thread: &str,
        turn: &str,
        id: &str,
        offset: usize,
    ) -> Result<Value> {
        self.expire();
        let (event, index) = id.split_once(':').context("invalid_image")?;
        let event: i64 = event.parse().context("invalid_image")?;
        let index: usize = index.parse().context("invalid_image")?;
        ensure!(
            event > 0 && index < 1024 && id == format!("{event}:{index}"),
            "invalid_image"
        );
        // Check existence on cache hits too: deleted turns/events must not remain readable.
        ensure!(
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_turns t JOIN agent_events e ON e.turn_id=t.id AND e.thread_id=t.thread_id
                 WHERE t.thread_id=?1 AND t.id=?2 AND e.id=?3 AND e.kind IN ('visual','image','attachments','steer','tool_call','tool_call_update'))",
                params![thread, turn, event],
                |row| row.get::<_, bool>(0)
            )?,
            "invalid_image"
        );
        let key = (thread.to_owned(), turn.to_owned(), id.to_owned());
        if !self.0.iter().any(|entry| entry.key == key) {
            // Only identifiers emitted for this turn may be resolved. No path, URL
            // or general file operation is accepted by the wire API.
            ensure!(
                images(db, thread, turn)?.iter().any(|image| image.id == id),
                "invalid_image"
            );
            let (kind, payload): (String, String) = db.query_row(
                "SELECT kind,payload FROM agent_events WHERE id=?1 AND thread_id=?2 AND turn_id=?3",
                params![event,thread,turn], |row| Ok((row.get(0)?,row.get(1)?)))
                .optional()?.context("invalid_image")?;
            let data: Value = serde_json::from_str(&payload)?;
            let bytes = match kind.as_str() {
                "visual" => raster_visual(data["svg"].as_str().context("invalid_image")?)?,
                "image" => {
                    let encoded = data["data"].as_str().context("invalid_image")?;
                    ensure!(encoded.len() <= MAX_INPUT.div_ceil(3) * 4, "invalid_image");
                    raster(
                        &STANDARD.decode(encoded).context("invalid_image")?,
                        data["mime_type"].as_str().unwrap_or_default(),
                    )?
                }
                "tool_call" | "tool_call_update" => {
                    let content = &data["content"][index];
                    ensure!(
                        content["type"] == "content" && content["content"]["type"] == "image",
                        "invalid_image"
                    );
                    let image = &content["content"];
                    let encoded = image["data"].as_str().context("invalid_image")?;
                    ensure!(encoded.len() <= MAX_INPUT.div_ceil(3) * 4, "invalid_image");
                    raster(
                        &STANDARD.decode(encoded).context("invalid_image")?,
                        image["mimeType"].as_str().unwrap_or_default(),
                    )?
                }
                "attachments" | "steer" => {
                    let file = &data["attachments"][index];
                    ensure!(file["kind"] == "image", "invalid_image");
                    let path = Path::new(file["path"].as_str().context("invalid_image")?);
                    // Registered attachments may point outside the workspace, but
                    // links and nonregular files are never followed or opened.
                    ensure!(
                        path.is_absolute() && path.canonicalize().ok().as_deref() == Some(path),
                        "invalid_image"
                    );
                    let mut handle = open_image(path)?;
                    let meta = handle.metadata()?;
                    ensure!(
                        meta.is_file() && (1..=MAX_INPUT as u64).contains(&meta.len()),
                        "invalid_image"
                    );
                    let mut bytes = Vec::with_capacity(meta.len() as usize);
                    Read::by_ref(&mut handle)
                        .take(MAX_INPUT as u64 + 1)
                        .read_to_end(&mut bytes)?;
                    raster(&bytes, file["mime_type"].as_str().unwrap_or_default())?
                }
                _ => anyhow::bail!("invalid_image"),
            };
            ensure!(!bytes.is_empty() && bytes.len() <= MAX_PNG, "invalid_image");
            while self.0.len() >= 8
                || self.0.iter().map(|entry| entry.bytes.len()).sum::<usize>() + bytes.len()
                    > CACHE_BYTES
            {
                self.0.pop_front();
            }
            self.0.push_back(Cached {
                key: key.clone(),
                bytes,
                expires: Instant::now() + TTL,
            });
        }
        let entry = self
            .0
            .iter()
            .find(|entry| entry.key == key)
            .context("invalid_image")?;
        ensure!(offset < entry.bytes.len(), "invalid_cursor");
        let end = offset.saturating_add(CHUNK).min(entry.bytes.len());
        Ok(
            json!({"data": STANDARD.encode(&entry.bytes[offset..end]), "mime_type":"image/png", "offset":end, "total":entry.bytes.len(), "done":end==entry.bytes.len()}),
        )
    }
}

fn open_image(path: &Path) -> Result<File> {
    // Atomic NO_SYMLINKS covers every component, including a parent exchanged
    // between canonicalize and open. Older kernels fail closed (Linux >=5.6).
    let name = CString::new(path.as_os_str().as_bytes()).context("invalid_image")?;
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NONBLOCK) as u64;
    how.resolve = libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_NO_MAGICLINKS;
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            libc::AT_FDCWD,
            name.as_ptr(),
            &how,
            std::mem::size_of_val(&how),
        )
    };
    ensure!(fd >= 0, "invalid_image");
    Ok(unsafe { File::from_raw_fd(fd as i32) })
}

fn raster(bytes: &[u8], mime: &str) -> Result<Vec<u8>> {
    use image::ImageFormat;
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_INPUT,
        "invalid_image"
    );
    let format = match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::WebP,
        "image/gif" => ImageFormat::Gif,
        _ => anyhow::bail!("invalid_image"),
    };
    ensure!(
        image::guess_format(bytes).ok() == Some(format),
        "invalid_image"
    );
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().context("invalid_image")?;
    let decoded = if decoded.width() > SIDE || decoded.height() > SIDE {
        decoded.thumbnail(SIDE, SIDE)
    } else {
        decoded
    };
    let mut output = Cursor::new(Vec::new());
    decoded
        .write_to(&mut output, ImageFormat::Png)
        .context("invalid_image")?;
    ensure!(output.get_ref().len() <= MAX_PNG, "invalid_image");
    Ok(output.into_inner())
}

fn raster_visual(svg: &str) -> Result<Vec<u8>> {
    ensure!(svg.len() <= 200_000, "invalid_image");
    let lower = svg.to_ascii_lowercase();
    ensure!(
        !["<script", "<foreignobject", "<!entity", "<!doctype"]
            .iter()
            .any(|needle| lower.contains(needle)),
        "invalid_image"
    );
    // A fixed visual needs shapes and text, not recursive use/pattern/filter
    // programs. Bound node count/depth before letting the desktop renderer work.
    let document = roxmltree::Document::parse_with_options(
        svg,
        roxmltree::ParsingOptions {
            nodes_limit: 4000,
            ..Default::default()
        },
    )
    .context("invalid_image")?;
    for node in document.descendants().filter(|node| node.is_element()) {
        ensure!(node.ancestors().take(34).count() <= 33, "invalid_image");
        ensure!(
            matches!(
                node.tag_name().name(),
                "svg"
                    | "g"
                    | "defs"
                    | "title"
                    | "desc"
                    | "rect"
                    | "circle"
                    | "ellipse"
                    | "line"
                    | "polyline"
                    | "polygon"
                    | "path"
                    | "text"
                    | "tspan"
                    | "linearGradient"
                    | "radialGradient"
                    | "stop"
                    | "clipPath"
                    | "image"
            ),
            "invalid_image"
        );
        ensure!(
            !node
                .attributes()
                .any(|attribute| attribute.name().to_ascii_lowercase().starts_with("on")),
            "invalid_image"
        );
    }
    static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    });
    // Same resvg engine as desktop. Both href resolvers are disabled, including
    // data images/SVG: no file/network access, nested SVG or active browser code.
    let options = usvg::Options {
        fontdb: FONTS.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(svg, &options).context("invalid_image")?;
    let size = tree.size();
    let scale = 1f32.min(SIDE as f32 / size.width().max(size.height()));
    let mut pixels = tiny_skia::Pixmap::new(
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    )
    .context("invalid_image")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixels.as_mut(),
    );
    let bytes = pixels.encode_png().context("invalid_image")?;
    ensure!(bytes.len() <= MAX_PNG, "invalid_image");
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="#123456"/></svg>"##;
    #[test]
    fn visual_mockup_is_a_bounded_png_without_external_resources() {
        let bytes = raster_visual(SVG).unwrap();
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(&bytes[16..24], &[0, 0, 0, 40, 0, 0, 0, 20]);
        for href in [
            "file:///etc/passwd",
            "https://invalid.test/image.png",
            "data:image/svg+xml;base64,PHN2Zy8+",
        ] {
            let external = SVG.replace(
                "</svg>",
                &format!("<image href=\"{href}\" width=\"40\" height=\"20\"/></svg>"),
            );
            assert_eq!(raster_visual(&external).unwrap(), bytes);
        }
        assert!(raster_visual(&SVG.replace("</svg>", "<script>alert(1)</script></svg>")).is_err());
        assert!(raster_visual(&SVG.replace("</svg>", "<foreignObject/></svg>")).is_err());
        assert!(
            raster_visual(&SVG.replace("</svg>", "<use href=\"#loop\" id=\"loop\"/></svg>"))
                .is_err()
        );
        assert!(raster_visual(&SVG.replace("</svg>", "<filter id=\"expensive\"/></svg>")).is_err());
        assert!(
            raster_visual(&SVG.replace("</svg>", "<rect onload=\"alert(1)\"/></svg>")).is_err()
        );
        assert!(raster_visual(&"x".repeat(200_001)).is_err());
        let large = raster_visual(&SVG.replace(
            "width=\"40\" height=\"20\"",
            "width=\"999999\" height=\"999999\"",
        ))
        .unwrap();
        assert!(image::load_from_memory(&large).unwrap().width() <= SIDE);
    }
    #[test]
    fn raster_rejects_mismatched_truncated_active_and_oversized_images() {
        let png = raster_visual(SVG).unwrap();
        assert!(raster(&png, "image/png").is_ok());
        assert!(raster(&png, "image/jpeg").is_err());
        assert!(raster(&png[..30], "image/png").is_err());
        assert!(raster(SVG.as_bytes(), "image/svg+xml").is_err());
        assert!(raster(&vec![0; MAX_INPUT + 1], "image/png").is_err());
    }
    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE agent_turns(id TEXT,thread_id TEXT); CREATE TABLE agent_events(id INTEGER,thread_id TEXT,turn_id TEXT,kind TEXT,payload TEXT);
            INSERT INTO agent_turns VALUES('turn','thread');").unwrap();
        db.execute(
            "INSERT INTO agent_events VALUES(1,'thread','turn','visual',?1)",
            [json!({"svg":SVG,"title":"Mockup"}).to_string()],
        )
        .unwrap();
        db
    }
    #[test]
    fn identifiers_chunks_turns_and_registered_attachments_are_scoped() {
        let db = db();
        for event in -50..0 {
            db.execute("INSERT INTO agent_events VALUES(?1,'thread','turn','steer','{\"text\":\"no image\"}')",[event]).unwrap();
        }
        let list = images(&db, "thread", "turn").unwrap();
        assert_eq!(list[0].id, "1:0");
        let mut cache = Cache::default();
        let chunk = cache.read(&db, "thread", "turn", "1:0", 0).unwrap();
        assert_eq!(chunk["mime_type"], "image/png");
        assert_eq!(chunk["done"], true);
        assert!(cache.read(&db, "other", "turn", "1:0", 0).is_err());
        assert!(cache.read(&db, "thread", "other", "1:0", 0).is_err());
        for bad in ["1:1", "../foo", "file:///etc/passwd", "2:0"] {
            assert!(cache.read(&db, "thread", "turn", bad, 0).is_err());
        }
        assert!(
            cache
                .read(&db, "thread", "turn", "1:0", usize::MAX)
                .is_err()
        );
        let root = tempfile::tempdir().unwrap();
        let image_path = root.path().join("raster.png");
        std::fs::write(&image_path, raster_visual(SVG).unwrap()).unwrap();
        let attachment = |path: &Path| {
            json!({"attachments":[{"kind":"image","label":"Photo","path":path,"mime_type":"image/png"}]}).to_string()
        };
        db.execute(
            "INSERT INTO agent_events VALUES(2,'thread','turn','attachments',?1)",
            [attachment(&image_path)],
        )
        .unwrap();
        assert!(cache.read(&db, "thread", "turn", "2:0", 0).is_ok());
        let link = root.path().join("link.png");
        std::os::unix::fs::symlink(&image_path, &link).unwrap();
        db.execute(
            "INSERT INTO agent_events VALUES(3,'thread','turn','attachments',?1)",
            [attachment(&link)],
        )
        .unwrap();
        assert!(cache.read(&db, "thread", "turn", "3:0", 0).is_err());
        let parent_link = root.path().join("parent");
        std::os::unix::fs::symlink(root.path(), &parent_link).unwrap();
        db.execute(
            "INSERT INTO agent_events VALUES(4,'thread','turn','attachments',?1)",
            [attachment(&parent_link.join("raster.png"))],
        )
        .unwrap();
        assert!(cache.read(&db, "thread", "turn", "4:0", 0).is_err());
        db.execute("DELETE FROM agent_events WHERE id=1", [])
            .unwrap();
        assert!(cache.read(&db, "thread", "turn", "1:0", 0).is_err());
        db.execute("DELETE FROM agent_turns", []).unwrap();
        assert!(cache.read(&db, "thread", "turn", "2:0", 0).is_err());
    }

    #[test]
    fn inline_images_are_chunked_and_cache_expires_and_stays_bounded() {
        let db = db();
        let mut pixels = image::RgbaImage::new(256, 256);
        let mut seed = 12345u32;
        for byte in pixels.as_mut() {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *byte = seed as u8;
        }
        let mut output = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(&mut output, image::ImageFormat::Png)
            .unwrap();
        let png = output.into_inner();
        db.execute(
            "INSERT INTO agent_events VALUES(2,'thread','turn','image',?1)",
            [json!({"data":STANDARD.encode(&png),"mime_type":"image/png"}).to_string()],
        )
        .unwrap();
        let mut cache = Cache::default();
        let mut received = Vec::new();
        loop {
            let part = cache
                .read(&db, "thread", "turn", "2:0", received.len())
                .unwrap();
            let bytes = STANDARD.decode(part["data"].as_str().unwrap()).unwrap();
            assert!(bytes.len() <= CHUNK);
            received.extend(bytes);
            assert_eq!(part["offset"].as_u64().unwrap() as usize, received.len());
            if part["done"] == true {
                assert_eq!(part["total"].as_u64().unwrap() as usize, received.len());
                break;
            }
        }
        assert!(received.len() > CHUNK);
        assert_eq!(
            image::load_from_memory(&received).unwrap(),
            image::load_from_memory(&png).unwrap()
        );
        for entry in &mut cache.0 {
            entry.expires = Instant::now() - TTL;
        }
        cache.expire();
        assert!(cache.0.is_empty());
        // Malicious message images are never returned verbatim.
        db.execute(
            "INSERT INTO agent_events VALUES(3,'thread','turn','image',?1)",
            [json!({"data":STANDARD.encode(SVG),"mime_type":"image/png"}).to_string()],
        )
        .unwrap();
        assert!(cache.read(&db, "thread", "turn", "3:0", 0).is_err());
        let payload = json!({"data":STANDARD.encode(&png),"mime_type":"image/png"}).to_string();
        cache.read(&db, "thread", "turn", "1:0", 0).unwrap();
        for event in 4..=12 {
            db.execute(
                "INSERT INTO agent_events VALUES(?1,'thread','turn','image',?2)",
                params![event, payload],
            )
            .unwrap();
            if event <= 10 {
                cache
                    .read(&db, "thread", "turn", &format!("{event}:0"), 0)
                    .unwrap();
            }
        }
        assert_eq!(images(&db, "thread", "turn").unwrap().len(), MAX_IMAGES);
        assert!(cache.read(&db, "thread", "turn", "11:0", 0).is_err());
        assert_eq!(cache.0.len(), 8);
        assert!(cache.0.iter().map(|entry| entry.bytes.len()).sum::<usize>() <= CACHE_BYTES);
    }

    #[test]
    fn real_acp_tool_content_images_are_exposed_without_following_resources() {
        use agent_client_protocol::v1::schema::{
            ContentBlock, ImageContent, ResourceLink, TextContent, ToolCall, ToolCallUpdate,
            ToolCallUpdateFields,
        };
        let db = db();
        let png = raster_visual(SVG).unwrap();
        let content = vec![
            ContentBlock::Text(TextContent::new("A mockup")).into(),
            ContentBlock::ResourceLink(ResourceLink::new("private", "file:///etc/passwd")).into(),
            ContentBlock::Image(ImageContent::new(STANDARD.encode(&png), "image/png")).into(),
        ];
        let initial = ToolCall::new("mockup", "Generated mockup").content(content.clone());
        let update = ToolCallUpdate::new("mockup", ToolCallUpdateFields::new().content(content));
        for (event, kind, data) in [
            (2, "tool_call", serde_json::to_value(initial).unwrap()),
            (3, "tool_call_update", serde_json::to_value(update).unwrap()),
        ] {
            assert_eq!(data["content"][2]["content"]["mimeType"], "image/png");
            assert_eq!(data["content"][2]["type"], "content");
            assert_eq!(data["content"][2]["content"]["type"], "image");
            db.execute(
                "INSERT INTO agent_events VALUES(?1,'thread','turn',?2,?3)",
                params![event, kind, data.to_string()],
            )
            .unwrap();
        }
        let mut metadata = MetadataCache::default();
        let descriptors = metadata.get(&db, "thread", "turn").unwrap();
        assert_eq!(descriptors.len(), 3);
        let mut cache = Cache::default();
        for id in ["2:2", "3:2"] {
            assert_eq!(
                descriptors
                    .iter()
                    .find(|image| image.id == id)
                    .unwrap()
                    .source,
                "tool"
            );
            let part = cache.read(&db, "thread", "turn", id, 0).unwrap();
            assert!(
                STANDARD
                    .decode(part["data"].as_str().unwrap())
                    .unwrap()
                    .starts_with(b"\x89PNG")
            );
        }
        assert!(cache.read(&db, "thread", "turn", "2:1", 0).is_err());
        db.execute("DELETE FROM agent_events WHERE id IN (2,3)", [])
            .unwrap();
        assert_eq!(metadata.get(&db, "thread", "turn").unwrap().len(), 1);
        assert!(cache.read(&db, "thread", "turn", "2:2", 0).is_err());
    }
}
