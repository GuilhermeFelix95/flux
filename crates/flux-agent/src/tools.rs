//! As quatro ferramentas. Poucas e curtas: cada definição vai em todo pedido.
use flux_protocol::os::Canonical as _;

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{io::AsyncReadExt, process::Command};

const READ_LINES: usize = 400;
const LINE_CHARS: usize = 500;
/// Teto de uma saída (~4 mil tokens). O fim vale mais que o começo em logs.
const OUTPUT_CHARS: usize = 16_000;
const HEAD_CHARS: usize = 5_000;
const MAX_FILE: u64 = 4 * 1024 * 1024;

pub(crate) const NAMESPACE: &str = "code";

/// Aplica o teto de saída a um texto pronto.
pub(crate) fn cap(text: &str) -> String {
    let mut capture = Capture::default();
    capture.push(text.as_bytes());
    capture.finish()
}

pub(crate) fn definitions() -> Value {
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "type": "function", "name": name, "description": description, "strict": false,
            "parameters": {
                "type": "object", "properties": properties,
                "required": required, "additionalProperties": false
            }
        })
    };
    let string = json!({"type": "string"});
    let number = json!({"type": "integer"});
    json!([{
        "type": "namespace",
        "name": NAMESPACE,
        "description": "Work on the project files.",
        "tools": [
            tool("read", "Read a text file with line numbers.",
                json!({"path": string, "offset": number, "limit": number}), &["path"]),
            tool("edit", "Replace exact text in a file. `old` must match once unless `all`.",
                json!({"path": string, "old": string, "new": string, "all": {"type": "boolean"}}),
                &["path", "old", "new"]),
            tool("write", "Create or overwrite a file.",
                json!({"path": string, "content": string}), &["path", "content"]),
            tool("bash", "Run a shell command in the project. Use rg to search.",
                json!({"command": string, "timeout": number}), &["command"]),
        ]
    }])
}

#[derive(Debug, PartialEq)]
pub(crate) enum Kind {
    Read,
    Edit,
    Execute,
    /// Ferramenta de um servidor MCP.
    Other,
}

#[derive(Clone)]
pub(crate) struct Call {
    /// Servidor MCP que a oferece; `None` para as quatro ferramentas do projeto.
    pub server: Option<String>,
    pub name: String,
    pub args: Value,
}

impl Call {
    pub fn kind(&self) -> Kind {
        if self.server.is_some() {
            return Kind::Other;
        }
        match self.name.as_str() {
            "read" => Kind::Read,
            "edit" | "write" => Kind::Edit,
            _ => Kind::Execute,
        }
    }

    fn text(&self, key: &str) -> &str {
        self.args[key].as_str().unwrap_or_default()
    }

    /// Uma linha para a interface e para o pedido de permissão.
    pub fn title(&self) -> String {
        if self.server.is_some() {
            // Delegar gasta cota: quem aprova precisa ver o modelo.
            return match self.args["model"].as_str() {
                Some(model) => format!("{} · {model}", self.name),
                None => self.name.clone(),
            };
        }
        let detail = match self.name.as_str() {
            "bash" => self.text("command"),
            _ => self.text("path"),
        };
        format!("{} {detail}", self.name)
    }

    /// Ler dentro do projeto é livre; o resto pede permissão.
    pub fn needs_permission(&self, root: &Path) -> bool {
        self.kind() != Kind::Read || !inside(root, &resolve(root, self.text("path")))
    }
}

fn resolve(root: &Path, path: &str) -> PathBuf {
    root.join(path)
}

/// O caminho, já sem `..` nem links, fica dentro do projeto?
fn inside(root: &Path, path: &Path) -> bool {
    match (root.canonical(), path.canonical()) {
        (Ok(root), Ok(path)) => path.starts_with(root),
        _ => false,
    }
}

/// Leituras já presentes no contexto: reler o mesmo trecho sem mudança não gasta tokens de novo.
#[derive(Default)]
pub(crate) struct Seen {
    reads: HashMap<(PathBuf, u64, u64), u64>,
}

impl Seen {
    pub fn forget(&mut self) {
        self.reads.clear();
    }
}

pub(crate) async fn run(root: &Path, call: &Call, seen: &mut Seen) -> Result<String, String> {
    match call.name.as_str() {
        "read" => read(root, call, seen),
        "edit" => edit(root, call),
        "write" => write(root, call),
        "bash" => bash(root, call).await,
        other => Err(format!("unknown tool: {other}")),
    }
}

fn load(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() > MAX_FILE {
        return Err("file too large; use bash with rg, head or sed".into());
    }
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}

fn read(root: &Path, call: &Call, seen: &mut Seen) -> Result<String, String> {
    let path = resolve(root, call.text("path"));
    let text = load(&path)?;
    let offset = call.args["offset"].as_u64().unwrap_or(1).max(1);
    let limit = call.args["limit"]
        .as_u64()
        .unwrap_or(READ_LINES as u64)
        .clamp(1, 2000);
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    let hash = hasher.finish();
    if seen.reads.insert((path, offset, limit), hash) == Some(hash) {
        return Ok("(unchanged since your last read of this range; see above)".into());
    }
    let total = text.lines().count();
    let mut out = String::new();
    let mut next = None;
    for (number, line) in text
        .lines()
        .enumerate()
        .skip(offset as usize - 1)
        .take(limit as usize)
    {
        if out.len() >= OUTPUT_CHARS {
            next = Some(number + 1);
            break;
        }
        let cut = line.floor_char_boundary(LINE_CHARS);
        let more = if cut < line.len() { "…" } else { "" };
        out.push_str(&format!("{}\t{}{more}\n", number + 1, &line[..cut]));
    }
    let shown_to = offset as usize - 1 + out.lines().count();
    if let Some(next) = next.or((shown_to < total).then_some(shown_to + 1)) {
        out.push_str(&format!("({total} lines; continue at offset {next})\n"));
    }
    Ok(out)
}

fn edit(root: &Path, call: &Call) -> Result<String, String> {
    let path = resolve(root, call.text("path"));
    let text = load(&path)?;
    let (old, new) = (call.text("old"), call.text("new"));
    if old.is_empty() {
        return Err("`old` is empty; use write".into());
    }
    let all = call.args["all"].as_bool().unwrap_or(false);
    let count = text.matches(old).count();
    match count {
        0 => Err("`old` not found; read the file again".into()),
        n if n > 1 && !all => Err(format!("`old` matches {n} times; add context or set all")),
        _ => {
            let updated = if all {
                text.replace(old, new)
            } else {
                text.replacen(old, new, 1)
            };
            std::fs::write(&path, updated).map_err(|e| e.to_string())?;
            Ok(format!("ok ({} replaced)", if all { count } else { 1 }))
        }
    }
}

fn write(root: &Path, call: &Call) -> Result<String, String> {
    let path = resolve(root, call.text("path"));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, call.text("content")).map_err(|e| e.to_string())?;
    Ok("ok".into())
}

/// Mata o grupo inteiro: cancelar não pode deixar filhos do comando rodando.
struct Group(Option<u32>);

impl Drop for Group {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.0.and_then(|pid| i32::try_from(pid).ok()) {
            // SAFETY: só envia um sinal ao grupo criado por `process_group(0)`.
            unsafe { libc::killpg(pid, libc::SIGKILL) };
        }
        #[cfg(windows)]
        if let Some(pid) = self.0 {
            flux_protocol::os::kill_tree(pid);
        }
    }
}

/// Guarda o começo e o fim sem deixar a memória crescer com a saída.
#[derive(Default)]
struct Capture {
    head: Vec<u8>,
    tail: Vec<u8>,
    dropped: usize,
}

impl Capture {
    fn push(&mut self, mut bytes: &[u8]) {
        let room = HEAD_CHARS.saturating_sub(self.head.len()).min(bytes.len());
        self.head.extend_from_slice(&bytes[..room]);
        bytes = &bytes[room..];
        self.tail.extend_from_slice(bytes);
        let keep = OUTPUT_CHARS - HEAD_CHARS;
        if self.tail.len() > keep * 2 {
            let excess = self.tail.len() - keep;
            self.tail.drain(..excess);
            self.dropped += excess;
        }
    }

    fn finish(mut self) -> String {
        let keep = OUTPUT_CHARS - HEAD_CHARS;
        if self.tail.len() > keep {
            let excess = self.tail.len() - keep;
            self.tail.drain(..excess);
            self.dropped += excess;
        }
        let mut out = String::from_utf8_lossy(&self.head).into_owned();
        if self.dropped > 0 {
            out.push_str(&format!("\n…({} bytes omitted)…\n", self.dropped));
        }
        out.push_str(&String::from_utf8_lossy(&self.tail));
        out
    }
}

async fn bash(root: &Path, call: &Call) -> Result<String, String> {
    let timeout = call.args["timeout"].as_u64().unwrap_or(120).clamp(1, 600);
    let shell = if cfg!(windows) { "cmd" } else { "bash" };
    let flag = if cfg!(windows) { "/C" } else { "-c" };
    let mut command = Command::new(shell);
    // Um só cano, para erros e saída ficarem na ordem em que aconteceram.
    let script = if cfg!(windows) {
        call.text("command").to_owned()
    } else {
        format!("exec 2>&1\n{}", call.text("command"))
    };
    command
        .arg(flag)
        .arg(script)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let group = Group(child.id());
    let mut pipe = child.stdout.take().ok_or("no stdout")?;
    let mut capture = Capture::default();
    let finished = tokio::time::timeout(Duration::from_secs(timeout), async {
        let mut chunk = [0; 8192];
        loop {
            match pipe.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => capture.push(&chunk[..n]),
            }
        }
        child.wait().await
    })
    .await;
    drop(group);
    let mut out = capture.finish();
    match finished {
        Ok(Ok(status)) if status.success() => {
            if out.is_empty() {
                out = "(no output)".into();
            }
            Ok(out)
        }
        Ok(Ok(status)) => Err(format!(
            "{out}\n(exit {})",
            status.code().map_or("signal".into(), |c| c.to_string())
        )),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err(format!("{out}\n(timed out after {timeout}s)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Value) -> Call {
        Call {
            server: None,
            name: name.into(),
            args,
        }
    }

    #[tokio::test]
    async fn read_edit_and_write() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut seen = Seen::default();
        let write = call(
            "write",
            json!({"path": "src/a.txt", "content": "um\ndois\num\n"}),
        );
        run(root, &write, &mut seen).await.unwrap();
        let read = call("read", json!({"path": "src/a.txt"}));
        assert_eq!(
            run(root, &read, &mut seen).await.unwrap(),
            "1\tum\n2\tdois\n3\tum\n"
        );
        assert!(
            run(root, &read, &mut seen)
                .await
                .unwrap()
                .starts_with("(unchanged")
        );

        let edit = call(
            "edit",
            json!({"path": "src/a.txt", "old": "um", "new": "1"}),
        );
        assert!(
            run(root, &edit, &mut seen)
                .await
                .unwrap_err()
                .contains("2 times")
        );
        let edit = call(
            "edit",
            json!({"path": "src/a.txt", "old": "dois", "new": "2"}),
        );
        run(root, &edit, &mut seen).await.unwrap();
        // Mudou no disco: a releitura volta inteira.
        assert!(run(root, &read, &mut seen).await.unwrap().contains("2\t2"));
    }

    #[tokio::test]
    async fn long_reads_say_where_to_continue() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("g"), "linha\n".repeat(1000)).unwrap();
        let out = run(
            dir.path(),
            &call("read", json!({"path": "g"})),
            &mut Seen::default(),
        )
        .await
        .unwrap();
        assert!(
            out.ends_with("(1000 lines; continue at offset 401)\n"),
            "{out}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn command_output_is_bounded_and_keeps_both_ends() {
        let dir = tempfile::tempdir().unwrap();
        let big = call(
            "bash",
            json!({"command": "echo INICIO; seq 1 200000; echo FIM >&2"}),
        );
        let out = run(dir.path(), &big, &mut Seen::default()).await.unwrap();
        assert!(out.len() < OUTPUT_CHARS + 100, "{}", out.len());
        assert!(out.starts_with("INICIO") && out.ends_with("FIM\n"));
        assert!(out.contains("bytes omitted"));
        let fail = call("bash", json!({"command": "exit 3"}));
        let error = run(dir.path(), &fail, &mut Seen::default())
            .await
            .unwrap_err();
        assert!(error.contains("exit 3"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_timeout_kills_the_whole_command() {
        let dir = tempfile::tempdir().unwrap();
        let slow = call(
            "bash",
            json!({"command": "(sleep 3; touch depois) & sleep 30", "timeout": 1}),
        );
        let error = run(dir.path(), &slow, &mut Seen::default())
            .await
            .unwrap_err();
        assert!(error.contains("timed out"));
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!dir.path().join("depois").exists());
    }

    #[test]
    fn only_reads_inside_the_project_run_without_asking() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "").unwrap();
        let free = |name: &str, path: &str| {
            !call(name, json!({"path": path})).needs_permission(dir.path())
        };
        assert!(free("read", "a"));
        assert!(!free("read", "/etc/hostname"));
        assert!(!free("read", "../"));
        assert!(!free("write", "a"));
        assert!(!free("bash", "a"));
    }
}
