//! Host de plugins LPP v1: descoberta via `plugin.toml`, subprocessos NDJSON sobre `stdio`,
//! isolamento de crash, `plugin_kv` e blocos declarativos `ui` / `tui`.
use flux_protocol::os::Canonical as _;

use flux_protocol::{tr, trf};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{
    CreateTerminal, KeybindingConflict, PluginBlockInstance, PluginBlockSpec, PluginCommandSpec,
    PluginInfo, PluginKeybindingSpec, PluginNotification, PluginSlotInfo, PluginSlotSpec,
    PluginState, PluginStatusItem, PluginStatusItemSpec, PluginTheme, SlotKind,
};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc};

use crate::server::Daemon;

#[derive(Debug, Clone, Deserialize)]
struct Manifest {
    id: String,
    name: String,
    #[serde(default = "default_version")]
    version: String,
    #[serde(default)]
    description: String,
    /// Dispensável em plugin só de temas.
    #[serde(default)]
    command: Vec<String>,
    #[serde(default)]
    contributes: Contributes,
}

fn default_version() -> String {
    "0.1.0".into()
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Contributes {
    commands: Vec<PluginCommandSpec>,
    blocks: Vec<PluginBlockSpec>,
    themes: Vec<ThemeSpec>,
    slots: Vec<PluginSlotSpec>,
    events: Vec<String>,
    keybindings: Vec<PluginKeybindingSpec>,
    status_items: Vec<PluginStatusItemSpec>,
    instructions: Vec<InstructionSpec>,
}

#[derive(Debug, Clone, Deserialize)]
struct InstructionSpec {
    path: String,
}

const MAX_INSTRUCTIONS_BYTES: usize = 16 * 1024;

/// Lê os arquivos de instruções de um plugin, limitados em conjunto e presos à pasta dele.
fn load_instructions(dir: &Path, specs: &[InstructionSpec]) -> Result<String> {
    let mut text = String::new();
    if specs.is_empty() {
        return Ok(text);
    }
    let root = dir.canonical()?;
    for spec in specs {
        let file = dir.join(&spec.path).canonical()?;
        ensure!(
            file.starts_with(&root),
            tr!(
                "o arquivo de instruções sai da pasta do plugin",
                "the instructions file is outside the plugin folder"
            )
        );
        let meta = fs::metadata(&file)?;
        ensure!(
            meta.is_file() && meta.len() <= MAX_INSTRUCTIONS_BYTES as u64,
            tr!(
                "as instruções devem somar até 16 KiB",
                "instructions must add up to 16 KiB at most"
            )
        );
        let content = fs::read_to_string(file)?;
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(content.trim());
        ensure!(
            text.len() <= MAX_INSTRUCTIONS_BYTES,
            tr!(
                "as instruções devem somar até 16 KiB",
                "instructions must add up to 16 KiB at most"
            )
        );
    }
    Ok(text)
}

const RESERVED_SHORTCUTS: [&str; 9] = [
    "ctrl+k",
    "ctrl+b",
    "ctrl+,",
    "ctrl+u",
    "ctrl+\\",
    "ctrl+shift+t",
    "ctrl+shift+d",
    "ctrl+shift+w",
    "ctrl+alt+shift+r",
];

const STATUS_TONES: [&str; 5] = ["neutral", "info", "success", "warn", "error"];
const NOTIFY_LEVELS: [&str; 4] = ["info", "success", "warn", "error"];
const MAX_STATUS_TEXT_CHARS: usize = 64;
const MAX_NOTIFY_TITLE_CHARS: usize = 80;
const MAX_NOTIFY_BODY_CHARS: usize = 240;
const MAX_NOTIFIES_PER_WINDOW: usize = 5;
const NOTIFY_WINDOW: Duration = Duration::from_secs(10);
const MAX_AUTO_RESTARTS: u8 = 3;
const RESTART_BACKOFF_MS: [u64; MAX_AUTO_RESTARTS as usize] = [1_000, 3_000, 10_000];

fn restart_delay(attempt: u8) -> Option<Duration> {
    let index = attempt.checked_sub(1)?;
    if attempt > MAX_AUTO_RESTARTS {
        return None;
    }
    Some(Duration::from_millis(
        RESTART_BACKOFF_MS[usize::from(index)],
    ))
}

#[derive(Debug, PartialEq, Eq)]
enum CrashedStartBlock {
    Limit,
    Backoff,
}

fn crashed_start_block(
    crashes: u8,
    restart_at: Option<Instant>,
    now: Instant,
) -> Option<CrashedStartBlock> {
    if crashes > MAX_AUTO_RESTARTS {
        return Some(CrashedStartBlock::Limit);
    }
    restart_at
        .filter(|deadline| now < *deadline)
        .map(|_| CrashedStartBlock::Backoff)
}

fn truncate_chars(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let out: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        out
    } else {
        text.to_owned()
    }
}

/// Normaliza uma combinação de atalho para `ctrl+alt+shift+<tecla>` em minúsculas.
pub(crate) fn normalize_keys(raw: &str) -> Option<String> {
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut key: Option<String> = None;
    for part in raw.split('+') {
        let p = part.trim().to_ascii_lowercase();
        if p.is_empty() {
            continue;
        }
        match p.as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" | "option" => alt = true,
            "shift" => shift = true,
            other => {
                if key.is_some() {
                    return None;
                }
                key = Some(other.to_owned());
            }
        }
    }
    let key = key?;
    let mut parts = Vec::with_capacity(4);
    if ctrl {
        parts.push("ctrl");
    }
    if alt {
        parts.push("alt");
    }
    if shift {
        parts.push("shift");
    }
    parts.push(&key);
    Some(parts.join("+"))
}

fn apply_keybinding_conflicts(infos: &mut [PluginInfo]) {
    let mut claimed: BTreeMap<String, String> = BTreeMap::new();
    for info in infos.iter_mut() {
        info.keybinding_conflicts.clear();
        if info.state == PluginState::Disabled {
            continue;
        }
        for kb in &info.keybindings {
            if RESERVED_SHORTCUTS.contains(&kb.keys.as_str()) {
                info.keybinding_conflicts.push(KeybindingConflict {
                    keys: kb.keys.clone(),
                    reason: "reservado pelo Flux".into(),
                });
            } else if let Some(owner) = claimed.get(&kb.keys) {
                info.keybinding_conflicts.push(KeybindingConflict {
                    keys: kb.keys.clone(),
                    reason: trf!("em uso por {owner}", "in use by {owner}"),
                });
            } else {
                claimed.insert(kb.keys.clone(), info.name.clone());
            }
        }
    }
}

const ALLOWED_APP_ACTIONS: [&str; 13] = [
    "workspace.select",
    "workspace.new",
    "tab.select",
    "tab.close",
    "tab.new",
    "pane.split",
    "review.toggle",
    "sidebar.toggle",
    "settings.open",
    "palette.open",
    "window.minimize",
    "window.maximize",
    "window.close",
];

#[derive(Debug, Clone, Deserialize)]
struct ThemeSpec {
    id: String,
    name: String,
    path: PathBuf,
}

#[derive(Deserialize)]
struct ThemeFile {
    #[serde(default = "default_dark")]
    dark: bool,
    #[serde(default)]
    ansi: Vec<String>,
    #[serde(default)]
    background_image: Option<PathBuf>,
    #[serde(default)]
    background_opacity: Option<f32>,
    #[serde(flatten)]
    colors: BTreeMap<String, String>,
}

fn default_dark() -> bool {
    true
}

const THEME_COLORS: [&str; 12] = [
    "bg", "pane", "raise", "hover", "line", "focus", "fg", "mut", "acc", "warn", "ok", "bad",
];
const MAX_THEME_BYTES: u64 = 64 * 1024;
const MAX_BG_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
const BG_IMAGE_EXTS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

fn color(text: &str) -> Result<u32> {
    let hex = text
        .strip_prefix('#')
        .filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .with_context(|| {
            trf!(
                "cor inválida: {text} (use #RRGGBB)",
                "invalid color: {text} (use #RRGGBB)"
            )
        })?;
    Ok(u32::from_str_radix(hex, 16)?)
}

/// Lê um tema de dentro da pasta do plugin.
fn load_theme(dir: &Path, spec: &ThemeSpec) -> Result<PluginTheme> {
    let root_canon = dir.canonical()?;
    let file = dir.join(&spec.path).canonical()?;
    ensure!(
        file.starts_with(&root_canon),
        tr!(
            "o arquivo sai da pasta do plugin",
            "the file is outside the plugin folder"
        )
    );
    let meta = fs::metadata(&file)?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_THEME_BYTES,
        tr!(
            "o tema deve ser um arquivo de até 64 KiB",
            "the theme must be a file of up to 64 KiB"
        )
    );
    let theme: ThemeFile = serde_json::from_str(&fs::read_to_string(file)?)?;
    ensure!(
        theme.ansi.is_empty() || theme.ansi.len() == 16,
        "`ansi` precisa ter 16 cores"
    );
    let mut colors = BTreeMap::new();
    for (name, value) in theme.colors {
        ensure!(
            THEME_COLORS.contains(&name.as_str()),
            "cor desconhecida: {name}"
        );
        colors.insert(name, color(&value)?);
    }
    let mut background_stamp = 0;
    let background_image = match theme.background_image {
        Some(rel) => {
            let img = dir.join(&rel).canonical()?;
            ensure!(
                img.starts_with(&root_canon),
                tr!(
                    "a imagem de fundo sai da pasta do plugin",
                    "the background image is outside the plugin folder"
                )
            );
            let ext = img
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            ensure!(
                BG_IMAGE_EXTS.contains(&ext.as_str()),
                tr!(
                    "formato de imagem não suportado (use png, jpg, jpeg ou webp)",
                    "unsupported image format (use png, jpg, jpeg or webp)"
                )
            );
            let imeta = fs::metadata(&img)?;
            ensure!(
                imeta.is_file() && imeta.len() <= MAX_BG_IMAGE_BYTES,
                tr!(
                    "a imagem de fundo deve ter até 8 MiB",
                    "the background image must be up to 8 MiB"
                )
            );
            background_stamp = imeta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos() as u64)
                ^ imeta.len();
            Some(img.to_string_lossy().into_owned())
        }
        None => None,
    };
    let background_opacity = theme.background_opacity.map(|v| v.clamp(0.0, 1.0));
    Ok(PluginTheme {
        id: spec.id.clone(),
        name: spec.name.clone(),
        dark: theme.dark,
        colors,
        ansi: theme.ansi.iter().map(|c| color(c)).collect::<Result<_>>()?,
        background_image,
        background_opacity,
        background_stamp,
    })
}

/// `plugin.toml` conferido campo a campo, além do contraste dos temas.
fn review_manifest(dir: &Path, manifest: &Manifest) -> flux_protocol::PluginReport {
    let mut report = fs::read_to_string(dir.join("plugin.toml"))
        .ok()
        .and_then(|raw| toml::from_str::<Value>(&raw).ok())
        .map(|raw| flux_protocol::check_manifest(&raw))
        .unwrap_or_default();
    for spec in &manifest.contributes.themes {
        // `load_theme` já recusou o que sai da pasta ou passa do tamanho.
        if load_theme(dir, spec).is_ok()
            && let Ok(raw) = fs::read_to_string(dir.join(&spec.path))
            && let Ok(theme) = serde_json::from_str::<Value>(&raw)
        {
            report
                .warnings
                .extend(flux_protocol::check_theme_contrast(&spec.name, &theme));
        }
    }
    report
}

/// Temas válidos e o primeiro problema encontrado, se houver.
fn load_themes(dir: &Path, specs: &[ThemeSpec]) -> (Vec<PluginTheme>, Option<String>) {
    let mut themes = Vec::new();
    let mut error = None;
    for spec in specs {
        match load_theme(dir, spec) {
            Ok(theme) => themes.push(theme),
            Err(e) => {
                error.get_or_insert(format!("tema {}: {e:#}", spec.id));
            }
        }
    }
    (themes, error)
}

struct PendingRequest {
    deadline: Instant,
    method: String,
    timeout_ms: u64,
}

#[derive(Default)]
struct WatchdogState {
    entries: BTreeMap<u64, PendingRequest>,
    closed: bool,
}

#[derive(Default)]
struct RpcWatchdog {
    state: Mutex<WatchdogState>,
    ready: Condvar,
}

impl RpcWatchdog {
    fn track(&self, id: u64, method: &str, timeout: Duration) {
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        let deadline = Instant::now() + timeout;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return;
        }
        state.entries.insert(
            id,
            PendingRequest {
                deadline,
                method: method.to_owned(),
                timeout_ms,
            },
        );
        drop(state);
        self.ready.notify_all();
    }

    fn complete(&self, id: u64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.entries.remove(&id).is_some() {
            drop(state);
            self.ready.notify_all();
        }
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        state.entries.clear();
        drop(state);
        self.ready.notify_all();
    }

    fn wait_expired(&self) -> Option<PendingRequest> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if state.closed {
                return None;
            }
            let Some(deadline) = state.entries.values().map(|p| p.deadline).min() else {
                state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            let now = Instant::now();
            if deadline > now {
                let (guard, _) = self
                    .ready
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(|e| e.into_inner());
                state = guard;
                continue;
            }
            let id = state
                .entries
                .iter()
                .find(|(_, pending)| pending.deadline <= now)
                .map(|(id, _)| *id)?;
            return state.entries.remove(&id);
        }
    }
}

struct RunningProc {
    tx: mpsc::UnboundedSender<String>,
    child: Arc<Mutex<Child>>,
    stopping: Arc<Mutex<bool>>,
    pending: Arc<RpcWatchdog>,
}

impl RunningProc {
    fn handle(&self) -> RpcHandle {
        RpcHandle {
            tx: self.tx.clone(),
            pending: Arc::clone(&self.pending),
        }
    }
}

#[derive(Clone)]
struct RpcHandle {
    tx: mpsc::UnboundedSender<String>,
    pending: Arc<RpcWatchdog>,
}

fn rpc_timeout(daemon: &Daemon) -> Duration {
    Duration::from_millis(
        daemon
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .plugins
            .rpc_timeout_ms,
    )
}

fn send_rpc_request(
    handle: &RpcHandle,
    timeout: Duration,
    req_id: u64,
    method: &str,
    params: Value,
) {
    handle.pending.track(req_id, method, timeout);
    let line = json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "method": method,
        "params": params,
    })
    .to_string();
    if handle.tx.send(line).is_err() {
        handle.pending.complete(req_id);
    }
}

struct Entry {
    manifest: Manifest,
    dir: PathBuf,
    removable: bool,
    updating: bool,
    state: PluginState,
    error: Option<String>,
    proc: Option<RunningProc>,
    gen_seq: u64,
    crashes: u8,
    restart_at: Option<Instant>,
    themes: Vec<PluginTheme>,
    theme_error: Option<String>,
    warnings: Vec<String>,
    instructions: String,
    instructions_error: Option<String>,
}

impl Entry {
    fn info(&self) -> PluginInfo {
        let keybindings = self
            .manifest
            .contributes
            .keybindings
            .iter()
            .filter_map(|kb| {
                normalize_keys(&kb.keys).map(|keys| PluginKeybindingSpec {
                    keys,
                    command: kb.command.clone(),
                    block: kb.block.clone(),
                })
            })
            .collect();
        PluginInfo {
            id: self.manifest.id.clone(),
            name: self.manifest.name.clone(),
            version: self.manifest.version.clone(),
            description: self.manifest.description.clone(),
            dir: self
                .dir
                .canonical()
                .unwrap_or_else(|_| self.dir.clone())
                .to_string_lossy()
                .into_owned(),
            state: self.state,
            error: self
                .error
                .clone()
                .or_else(|| self.theme_error.clone())
                .or_else(|| self.instructions_error.clone()),
            removable: self.removable,
            commands: self.manifest.contributes.commands.clone(),
            blocks: self.manifest.contributes.blocks.clone(),
            themes: self.themes.clone(),
            slots: self.manifest.contributes.slots.clone(),
            events: self.manifest.contributes.events.clone(),
            keybindings,
            keybinding_conflicts: Vec::new(),
            status_items: self.manifest.contributes.status_items.clone(),
            pending_version: None,
            previous_version: None,
            warnings: self.warnings.clone(),
            instructions: !self.instructions.is_empty(),
        }
    }
}

pub struct PluginHost {
    plugins: Mutex<BTreeMap<String, Entry>>,
    github_ops: Mutex<()>,
    blocks: Mutex<BTreeMap<String, PluginBlockInstance>>,
    /// Última árvore `UiNode` enviada por slot (para dedup e limpeza ao desativar).
    slot_roots: Mutex<BTreeMap<SlotKind, (String, Value)>>,
    /// Último snapshot de estado enviado para cada `(plugin_id, slot)` (evita spam).
    last_slot_sent: Mutex<BTreeMap<(String, String), Value>>,
    /// Pílulas de status ativas na barra de abas: `(plugin_id, item_id) -> item`.
    status_items: Mutex<BTreeMap<(String, String), PluginStatusItem>>,
    /// Rate-limit defensivo de `notify/push` por plugin.
    notify_times: Mutex<BTreeMap<String, VecDeque<Instant>>>,
    next_id: AtomicU64,
    events: broadcast::Sender<Value>,
}

impl Default for PluginHost {
    fn default() -> Self {
        let (events, _) = broadcast::channel(128);
        Self {
            plugins: Mutex::default(),
            github_ops: Mutex::default(),
            blocks: Mutex::default(),
            slot_roots: Mutex::default(),
            last_slot_sent: Mutex::default(),
            status_items: Mutex::default(),
            notify_times: Mutex::default(),
            next_id: AtomicU64::new(1),
            events,
        }
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// O id vira nome de arquivo e chave no banco. `flux` é reservado ao núcleo.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id != "flux"
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Aceita apenas a URL HTTPS da raiz de um repositório público do GitHub.
fn github_repository_url(input: &str) -> Result<String> {
    let path = input
        .trim()
        .strip_prefix("https://github.com/")
        .context(tr!(
            "informe uma URL HTTPS de repositório do GitHub",
            "enter a GitHub repository HTTPS URL"
        ))?;
    let mut parts = path.trim_end_matches('/').split('/');
    let owner = parts.next().unwrap_or_default();
    let repository = parts.next().unwrap_or_default().trim_end_matches(".git");
    let valid_part = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    ensure!(
        valid_part(owner) && valid_part(repository) && parts.next().is_none(),
        tr!(
            "a URL deve apontar para a raiz de um repositório GitHub",
            "the URL must point to the root of a GitHub repository"
        )
    );
    Ok(format!("https://github.com/{owner}/{repository}.git"))
}

fn github_git(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    let output = Command::new("git")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "credential.helper=",
            "-c",
            "protocol.file.allow=never",
            "-c",
            "protocol.ext.allow=never",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_TEMPLATE_DIR")
        .env_remove("GIT_SSL_NO_VERIFY")
        .env("GIT_HTTP_LOW_SPEED_LIMIT", "100")
        .env("GIT_HTTP_LOW_SPEED_TIME", "30")
        .stdin(Stdio::null())
        .output()
        .context(tr!("não foi possível iniciar git", "could not start git"))?;
    ensure!(
        output.status.success(),
        tr!(
            "falha ao consultar ou atualizar repositório GitHub",
            "failed to query or update the GitHub repository"
        )
    );
    Ok(output)
}

/// Ficam ao lado de `plugins/`, fora do alcance do sandbox dos agentes.
const PENDING_DIR: &str = "plugin-updates";
const BACKUP_DIR: &str = "plugin-backups";

/// Teto para uma pasta de plugin criada por agente.
const MAX_LOCAL_FILES: usize = 500;
const MAX_LOCAL_BYTES: u64 = 20 * 1024 * 1024;

/// Põe `source` no lugar de `destination`, guardando a que sai em `keep`. `source` pode ser o
/// próprio `keep`. Se a troca falhar, a pasta instalada volta.
fn replace_dir(source: &Path, destination: &Path, keep: Option<&Path>) -> Result<()> {
    let parent = destination
        .parent()
        .context(tr!("diretório inválido", "invalid directory"))?;
    fs::create_dir_all(parent)?;
    let incoming = source.with_extension("incoming");
    let outgoing = source.with_extension("outgoing");
    let _ = fs::remove_dir_all(&incoming);
    let _ = fs::remove_dir_all(&outgoing);
    fs::rename(source, &incoming)?;
    let existed = destination.exists();
    if existed {
        fs::rename(destination, &outgoing)?;
    }
    if let Err(error) = fs::rename(&incoming, destination) {
        if existed {
            fs::rename(&outgoing, destination)?;
        }
        fs::rename(&incoming, source)?;
        return Err(error.into());
    }
    if existed {
        match keep {
            Some(keep) => {
                let _ = fs::remove_dir_all(keep);
                if let Some(folder) = keep.parent() {
                    fs::create_dir_all(folder)?;
                }
                fs::rename(&outgoing, keep)?;
            }
            None => fs::remove_dir_all(&outgoing)?,
        }
    }
    Ok(())
}

/// Copia só arquivos e pastas comuns: um link levaria para fora da pasta do plugin.
fn copy_plugin_dir(from: &Path, to: &Path, total: &mut (usize, u64)) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() == ".git" {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path())?;
        let target = to.join(entry.file_name());
        total.0 += 1;
        total.1 += if meta.is_file() { meta.len() } else { 0 };
        ensure!(
            total.0 <= MAX_LOCAL_FILES && total.1 <= MAX_LOCAL_BYTES,
            tr!(
                "pasta de plugin grande demais (máximo de 500 arquivos e 20 MB)",
                "plugin folder too large (500 files and 20 MB at most)"
            )
        );
        if meta.is_dir() {
            copy_plugin_dir(&entry.path(), &target, total)?;
        } else {
            ensure!(
                meta.is_file(),
                tr!(
                    "a pasta do plugin não pode ter links nem arquivos especiais",
                    "the plugin folder cannot have links or special files"
                )
            );
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn kv_get(daemon: &Daemon, plugin_id: &str, key: &str) -> Result<Value> {
    let text: Option<String> = daemon
        .db()
        .query_row(
            "SELECT value_json FROM plugin_kv WHERE plugin_id = ?1 AND key = ?2",
            params![plugin_id, key],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match text {
        Some(text) => serde_json::from_str(&text)?,
        None => Value::Null,
    })
}

fn kv_set(daemon: &Daemon, plugin_id: &str, key: &str, value: &Value) -> Result<()> {
    daemon.db().execute(
        "INSERT INTO plugin_kv (plugin_id, key, value_json, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(plugin_id, key) DO UPDATE
         SET value_json = excluded.value_json, updated_at = excluded.updated_at",
        params![plugin_id, key, value.to_string(), now_secs()],
    )?;
    Ok(())
}

impl PluginHost {
    fn github_check_one(&self, daemon: &Daemon, id: &str) -> Result<Value> {
        ensure!(
            valid_id(id),
            tr!("identificador inválido", "invalid identifier")
        );
        let url = kv_get(daemon, "flux", &format!("github:{id}"))?;
        let url = github_repository_url(url.as_str().context(tr!(
            "plugin não foi instalado pelo GitHub",
            "the plugin was not installed from GitHub"
        ))?)?;
        let (dir, version, removable) = {
            let map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
            let entry = map
                .get(id)
                .context(tr!("plugin não encontrado", "plugin not found"))?;
            (
                entry.dir.clone(),
                entry.manifest.version.clone(),
                entry.removable,
            )
        };
        ensure!(
            removable,
            tr!(
                "plugin fora do diretório do usuário",
                "the plugin is outside the user directory"
            )
        );
        let shallow = github_git(&dir, &["rev-parse", "--is-shallow-repository"])?;
        let shallow = String::from_utf8_lossy(&shallow.stdout).trim() == "true";
        let mut fetch = vec!["fetch", "--no-tags"];
        if shallow {
            fetch.push("--unshallow");
        }
        fetch.extend(["--", url.as_str(), "HEAD"]);
        github_git(&dir, &fetch)?;
        let raw = github_git(&dir, &["show", "FETCH_HEAD:plugin.toml"])?;
        ensure!(
            raw.stdout.len() <= 1024 * 1024,
            "manifesto remoto muito grande"
        );
        let manifest: Manifest = toml::from_str(std::str::from_utf8(&raw.stdout)?)?;
        ensure!(
            manifest.id == id,
            tr!(
                "identificador do manifesto remoto mudou",
                "the remote manifest identifier changed"
            )
        );
        let runs = !manifest.contributes.commands.is_empty()
            || !manifest.contributes.blocks.is_empty()
            || !manifest.contributes.slots.is_empty();
        ensure!(
            !runs || !manifest.command.is_empty(),
            tr!(
                "manifesto remoto não declara comando",
                "the remote manifest does not declare a command"
            )
        );
        let status = github_git(
            &dir,
            &[
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--ignored",
            ],
        )?;
        Ok(
            json!({"id": id, "url": url, "version": version, "remote_version": manifest.version,
            "available": version != manifest.version, "modified": !status.stdout.is_empty()}),
        )
    }

    fn github_check_all(&self, daemon: &Daemon) -> Vec<Value> {
        self.discover(daemon);
        self.list(daemon)
            .into_iter()
            .filter_map(|plugin| {
                let origin = kv_get(daemon, "flux", &format!("github:{}", plugin.id)).ok()?;
                origin.as_str()?;
                Some(
                    self.github_check_one(daemon, &plugin.id).unwrap_or_else(
                        |error| json!({"id": plugin.id, "error": error.to_string()}),
                    ),
                )
            })
            .collect()
    }

    fn github_update(&self, daemon: &Arc<Daemon>, id: &str) -> Result<Value> {
        let info = self.github_check_one(daemon, id)?;
        ensure!(
            info["available"] == true,
            tr!("não há nova versão disponível", "no new version available")
        );
        ensure!(
            info["modified"] == false,
            tr!(
                "atualização bloqueada: há alterações locais",
                "update blocked: there are local changes"
            )
        );
        let (dir, was_running) = {
            let mut map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
            let entry = map
                .get_mut(id)
                .context(tr!("plugin não encontrado", "plugin not found"))?;
            entry.updating = true;
            (entry.dir.clone(), entry.state == PluginState::Running)
        };
        self.stop_proc(id);
        let update = github_git(
            &dir,
            &["merge", "--ff-only", "--no-overwrite-ignore", "FETCH_HEAD"],
        );
        self.discover(daemon);
        self.finish_update(daemon, id, was_running)?;
        update?;
        Ok(json!({"id": id}))
    }

    fn install_github(&self, daemon: &Daemon, input: &str) -> Result<Value> {
        let url = github_repository_url(input)?;
        let root = Self::user_plugins_dir(daemon).context(tr!(
            "diretório de plugins indisponível",
            "plugins directory unavailable"
        ))?;
        fs::create_dir_all(&root)?;
        let staging = root
            .parent()
            .context(tr!("diretório inválido", "invalid directory"))?
            .join(format!(
                ".plugin-download-{}-{}",
                std::process::id(),
                self.next_id.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir(&staging)?;
        let result = (|| -> Result<Value> {
            let checkout = staging.join("repo");
            let status = Command::new("git")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "credential.helper=",
                    "-c",
                    "protocol.file.allow=never",
                    "-c",
                    "protocol.ext.allow=never",
                    "clone",
                    "--depth=1",
                    "--",
                    &url,
                ])
                .arg(&checkout)
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_HTTP_LOW_SPEED_LIMIT", "100")
                .env("GIT_HTTP_LOW_SPEED_TIME", "30")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_CONFIG_COUNT")
                .env_remove("GIT_TEMPLATE_DIR")
                .env_remove("GIT_SSL_NO_VERIFY")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .context(tr!("não foi possível iniciar git", "could not start git"))?;
            ensure!(
                status.success(),
                tr!(
                    "não foi possível baixar o repositório público",
                    "could not download the public repository"
                )
            );
            let manifest_path = checkout.join("plugin.toml");
            ensure!(
                fs::symlink_metadata(&manifest_path)?.file_type().is_file(),
                tr!(
                    "plugin.toml deve ser um arquivo na raiz",
                    "plugin.toml must be a file at the root"
                )
            );
            let manifest: Manifest = toml::from_str(&fs::read_to_string(manifest_path)?)?;
            ensure!(
                valid_id(&manifest.id) && manifest.id != "browser",
                tr!(
                    "identificador de plugin inválido ou reservado",
                    "invalid or reserved plugin identifier"
                )
            );
            let runs = !manifest.contributes.commands.is_empty()
                || !manifest.contributes.blocks.is_empty()
                || !manifest.contributes.slots.is_empty();
            ensure!(
                !runs || !manifest.command.is_empty(),
                tr!(
                    "manifesto não declara comando",
                    "the manifest does not declare a command"
                )
            );
            self.discover(daemon);
            ensure!(
                !self
                    .plugins
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(&manifest.id),
                tr!(
                    "já existe um plugin com esse identificador",
                    "a plugin with this identifier already exists"
                )
            );
            let destination = root.join(&manifest.id);
            let disabled_key = format!("disabled:{}", manifest.id);
            let origin_key = format!("github:{}", manifest.id);
            let previous_disabled = kv_get(daemon, "flux", &disabled_key)?;
            let previous_origin = kv_get(daemon, "flux", &origin_key)?;
            fs::create_dir(&destination).context(tr!(
                "já existe um diretório com esse identificador",
                "a directory with this identifier already exists"
            ))?;
            let installed = (|| -> Result<()> {
                kv_set(daemon, "flux", &disabled_key, &json!(true))?;
                kv_set(daemon, "flux", &origin_key, &json!(url))?;
                for entry in fs::read_dir(&checkout)? {
                    let entry = entry?;
                    if entry.file_name() != "plugin.toml" {
                        fs::rename(entry.path(), destination.join(entry.file_name()))?;
                    }
                }
                fs::rename(
                    checkout.join("plugin.toml"),
                    destination.join("plugin.toml"),
                )?;
                Ok(())
            })();
            if installed.is_err() {
                let _ = fs::remove_dir_all(&destination);
                let _ = kv_set(daemon, "flux", &disabled_key, &previous_disabled);
                let _ = kv_set(daemon, "flux", &origin_key, &previous_origin);
            }
            installed?;
            self.discover(daemon);
            self.emit("reloaded", json!({}));
            Ok(
                json!({"id": manifest.id, "name": manifest.name, "version": manifest.version, "url": url}),
            )
        })();
        let _ = fs::remove_dir_all(staging);
        result
    }

    /// Instala ou atualiza uma pasta escrita por um agente. O agente roda em sandbox e não
    /// alcança o diretório de plugins; quem grava é o daemon.
    fn install_local(&self, daemon: &Daemon, input: &str) -> Result<Value> {
        let source = Path::new(input);
        ensure!(
            source.is_absolute() && source.is_dir(),
            tr!(
                "informe o caminho absoluto da pasta do plugin",
                "pass the absolute path of the plugin folder"
            )
        );
        let manifest_path = source.join("plugin.toml");
        ensure!(
            fs::symlink_metadata(&manifest_path).is_ok_and(|m| m.is_file()),
            tr!(
                "plugin.toml deve ser um arquivo na raiz",
                "plugin.toml must be a file at the root"
            )
        );
        let manifest: Manifest = toml::from_str(&fs::read_to_string(manifest_path)?)?;
        ensure!(
            valid_id(&manifest.id) && manifest.id != "browser" && manifest.id != "flux",
            tr!(
                "identificador de plugin inválido ou reservado",
                "invalid or reserved plugin identifier"
            )
        );
        let runs = !manifest.contributes.commands.is_empty()
            || !manifest.contributes.blocks.is_empty()
            || !manifest.contributes.slots.is_empty();
        ensure!(
            !runs || !manifest.command.is_empty(),
            tr!(
                "manifesto não declara comando",
                "the manifest does not declare a command"
            )
        );
        let (_, theme_error) = load_themes(source, &manifest.contributes.themes);
        if let Some(error) = theme_error {
            anyhow::bail!(error);
        }
        load_instructions(source, &manifest.contributes.instructions)?;
        let report = review_manifest(source, &manifest);
        ensure!(report.errors.is_empty(), report.errors.join("; "));

        let root = Self::user_plugins_dir(daemon).context(tr!(
            "diretório de plugins indisponível",
            "plugins directory unavailable"
        ))?;
        fs::create_dir_all(&root)?;
        ensure!(
            !source.canonical()?.starts_with(root.canonical()?),
            tr!(
                "a pasta de origem não pode estar dentro do diretório de plugins",
                "the source folder cannot be inside the plugins directory"
            )
        );
        self.discover(daemon);
        let destination = root.join(&manifest.id);
        let previous = self
            .plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&manifest.id)
            .map(|entry| {
                let only_themes = entry.manifest.command.is_empty()
                    && entry.manifest.contributes.instructions.is_empty();
                (entry.dir.clone(), only_themes)
            });
        let github = kv_get(daemon, "flux", &format!("github:{}", manifest.id))?.is_string();
        ensure!(
            !github
                && previous.as_ref().is_none_or(|(dir, _)| *dir == destination)
                && (!destination.exists() || Self::is_under_user_dir(&destination, Some(&root))),
            tr!(
                "já existe um plugin com esse identificador, de outra origem",
                "a plugin with this identifier already exists, from another source"
            )
        );

        let was_enabled = self
            .plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&manifest.id)
            .is_some_and(|e| e.state != PluginState::Disabled);
        // Só tema se atualiza sozinho. Código ou instruções novos num plugin ligado esperam o
        // usuário aplicar, com a versão atual funcionando até lá.
        let keeps_state = previous.is_some_and(|(_, only_themes)| only_themes)
            && manifest.command.is_empty()
            && manifest.contributes.instructions.is_empty();
        let pending = Self::kept_dir(daemon, PENDING_DIR, &manifest.id)
            .context(tr!("diretório inválido", "invalid directory"))?;
        let backup = Self::kept_dir(daemon, BACKUP_DIR, &manifest.id)
            .context(tr!("diretório inválido", "invalid directory"))?;
        let waits = was_enabled && !keeps_state && destination.is_dir();
        let staging = root
            .parent()
            .context(tr!("diretório inválido", "invalid directory"))?
            .join(format!(
                ".plugin-local-{}-{}",
                std::process::id(),
                self.next_id.fetch_add(1, Ordering::Relaxed)
            ));
        let result = (|| -> Result<()> {
            copy_plugin_dir(source, &staging.join("new"), &mut (0, 0))?;
            if waits {
                return replace_dir(&staging.join("new"), &pending, None);
            }
            let _ = fs::remove_dir_all(&pending);
            if !keeps_state {
                kv_set(
                    daemon,
                    "flux",
                    &format!("disabled:{}", manifest.id),
                    &json!(true),
                )?;
                self.unload(&manifest.id);
            }
            replace_dir(&staging.join("new"), &destination, Some(&backup))
        })();
        let _ = fs::remove_dir_all(staging);
        result?;
        if waits {
            self.emit("reloaded", json!({}));
            return Ok(
                json!({"id": manifest.id, "name": manifest.name, "version": manifest.version, "enabled": true, "pending": true, "warnings": report.warnings}),
            );
        }
        self.discover(daemon);
        let mut enabled = false;
        if let Some(entry) = self
            .plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&manifest.id)
        {
            if !keeps_state {
                entry.state = PluginState::Disabled;
                entry.error = None;
            }
            enabled = entry.state != PluginState::Disabled;
        }
        let mut warnings = report.warnings;
        warnings.extend(
            self.list(daemon)
                .into_iter()
                .filter(|p| p.id == manifest.id)
                .flat_map(|p| p.keybinding_conflicts)
                .map(|c| format!("{}: {}", c.keys, c.reason)),
        );
        self.emit("reloaded", json!({}));
        Ok(
            json!({"id": manifest.id, "name": manifest.name, "version": manifest.version, "enabled": enabled, "warnings": warnings}),
        )
    }

    fn kept_dir(daemon: &Daemon, folder: &str, id: &str) -> Option<PathBuf> {
        let root = Self::user_plugins_dir(daemon)?;
        Some(root.parent()?.join(folder).join(id))
    }

    /// Troca a pasta instalada pela versão guardada em `folder` e religa o que estava aberto.
    /// A que sai vira a anterior, para poder voltar.
    fn swap_version(&self, daemon: &Arc<Daemon>, id: &str, folder: &str) -> Result<Value> {
        ensure!(valid_id(id), tr!("plugin_id inválido", "invalid plugin_id"));
        let missing = tr!("não há versão guardada", "there is no stored version");
        let source = Self::kept_dir(daemon, folder, id).context(missing)?;
        ensure!(source.is_dir(), missing);
        let raw = fs::read_to_string(source.join("plugin.toml"))?;
        let manifest: Manifest = toml::from_str(&raw)?;
        ensure!(
            manifest.id == id,
            tr!("identificador inválido", "invalid identifier")
        );
        let destination = Self::user_plugins_dir(daemon).context(missing)?.join(id);
        let backup = Self::kept_dir(daemon, BACKUP_DIR, id).context(missing)?;
        let was_running = {
            let mut map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
            let entry = map
                .get_mut(id)
                .context(tr!("plugin não encontrado", "plugin not found"))?;
            ensure!(
                entry.dir == destination,
                tr!(
                    "plugin fora do diretório do usuário",
                    "the plugin is outside the user directory"
                )
            );
            entry.updating = true;
            entry.state == PluginState::Running
        };
        self.stop_proc(id);
        let swapped = replace_dir(&source, &destination, Some(&backup));
        self.discover(daemon);
        self.finish_update(daemon, id, was_running)?;
        swapped?;
        Ok(json!({"id": id}))
    }

    /// Depois de trocar os arquivos: fecha o que deixou de existir e reinicia o processo.
    fn finish_update(&self, daemon: &Arc<Daemon>, id: &str, was_running: bool) -> Result<()> {
        let (blocks, slots) = {
            let mut map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = map.get_mut(id) else {
                return Ok(());
            };
            entry.updating = false;
            // A versão nova não herda as quedas da antiga.
            entry.crashes = 0;
            entry.restart_at = None;
            entry.error = None;
            if entry.state == PluginState::Crashed {
                entry.state = PluginState::Stopped;
            }
            let contributes = &entry.manifest.contributes;
            (
                contributes
                    .blocks
                    .iter()
                    .map(|b| b.id.clone())
                    .collect::<Vec<_>>(),
                contributes.slots.iter().map(|s| s.slot).collect::<Vec<_>>(),
            )
        };
        let open = {
            let mut open = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
            open.retain(|_, b| b.plugin_id != id || blocks.contains(&b.block_id));
            open.values().any(|b| b.plugin_id == id && b.kind == "ui")
        };
        self.slot_roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|slot, (pid, _)| pid != id || slots.contains(slot));
        let restart = if was_running || open {
            self.ensure_running(daemon, id).map(|_| ())
        } else {
            Ok(())
        };
        if let Err(error) = &restart
            && let Some(entry) = self
                .plugins
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(id)
            && entry.state != PluginState::Disabled
        {
            entry.state = PluginState::Crashed;
            entry.error = Some(trf!(
                "atualizado, mas não foi possível reiniciar: {error:#}",
                "updated, but could not restart: {error:#}"
            ));
        }
        self.emit("reloaded", json!({}));
        Ok(())
    }

    /// Encerra o processo e tira da tela tudo que o plugin desenhou.
    fn unload(&self, id: &str) {
        self.stop_proc(id);
        self.blocks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, b| b.plugin_id != id);
        self.slot_roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, (pid, _)| pid != id);
        self.last_slot_sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(pid, _), _| pid != id);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    /// Emissor de `plugin.event` sem dados, para outros módulos do daemon.
    pub(crate) fn clone_emitter(&self) -> impl Fn(&str) + Send + Sync + 'static {
        let events = self.events.clone();
        move |kind| {
            let _ = events.send(json!({
                "jsonrpc": "2.0",
                "method": "plugin.event",
                "params": {"kind": kind, "data": {}}
            }));
        }
    }

    pub(crate) fn emit(&self, kind: &str, data: Value) {
        let _ = self.events.send(json!({
            "jsonrpc": "2.0",
            "method": "plugin.event",
            "params": {
                "kind": kind,
                "data": data,
            }
        }));
    }

    fn user_plugins_dir(daemon: &Daemon) -> Option<PathBuf> {
        daemon.paths.config.parent().map(|d| d.join("plugins"))
    }

    fn is_under_user_dir(dir: &Path, user_dir: Option<&Path>) -> bool {
        let Some(user_dir) = user_dir else {
            return false;
        };
        let (Ok(canon_dir), Ok(canon_user)) = (dir.canonical(), user_dir.canonical()) else {
            return false;
        };
        fs::symlink_metadata(dir).is_ok_and(|m| !m.file_type().is_symlink())
            && canon_dir.parent() == Some(canon_user.as_path())
    }

    fn search_roots(daemon: &Daemon) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(user_dir) = Self::user_plugins_dir(daemon) {
            roots.push(user_dir);
        }
        {
            let cfg = daemon.config.read().unwrap_or_else(|e| e.into_inner());
            for extra in &cfg.plugins.extra_paths {
                let p = PathBuf::from(extra);
                if p.is_dir() {
                    roots.push(p);
                }
            }
        }
        roots
    }

    /// Varre os diretórios de plugins e atualiza o catálogo sem derrubar processos já rodando.
    pub fn discover(&self, daemon: &Daemon) {
        let (enabled, cfg_disabled) = {
            let cfg = daemon.config.read().unwrap_or_else(|e| e.into_inner());
            (cfg.plugins.enabled, cfg.plugins.disabled.clone())
        };
        if !enabled {
            return;
        }
        let mut found: BTreeMap<String, (Manifest, PathBuf)> = BTreeMap::new();
        for root in Self::search_roots(daemon) {
            let Ok(entries) = fs::read_dir(&root) else {
                continue;
            };
            for entry in entries.flatten() {
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                let toml_path = dir.join("plugin.toml");
                let Ok(raw) = fs::read_to_string(&toml_path) else {
                    continue;
                };
                let manifest = match toml::from_str::<Manifest>(&raw) {
                    Ok(manifest) => manifest,
                    Err(error) => {
                        eprintln!("plugin ignorado, {}: {error}", toml_path.display());
                        continue;
                    }
                };
                let runs = !manifest.contributes.commands.is_empty()
                    || !manifest.contributes.blocks.is_empty()
                    || !manifest.contributes.slots.is_empty();
                if !valid_id(&manifest.id) || (runs && manifest.command.is_empty()) {
                    continue;
                }
                found.entry(manifest.id.clone()).or_insert((manifest, dir));
            }
        }

        // Por segurança, todo plugin novo entra desativado até ser ativado pelo usuário.
        let found: Vec<_> = found
            .into_iter()
            .map(|(id, (manifest, dir))| {
                let disabled = kv_get(daemon, "flux", &format!("disabled:{id}"))
                    .ok()
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true)
                    || cfg_disabled.contains(&id);
                (id, manifest, dir, disabled)
            })
            .collect();
        let found_ids: std::collections::HashSet<&str> =
            found.iter().map(|(id, ..)| id.as_str()).collect();
        let user_dir = Self::user_plugins_dir(daemon);
        let mut map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|id, entry| found_ids.contains(id.as_str()) || entry.proc.is_some());
        for (id, manifest, dir, disabled) in found {
            let removable = Self::is_under_user_dir(&dir, user_dir.as_deref());
            let (themes, theme_error) = load_themes(&dir, &manifest.contributes.themes);
            let (instructions, instructions_error) =
                match load_instructions(&dir, &manifest.contributes.instructions) {
                    Ok(text) => (text, None),
                    Err(e) => (String::new(), Some(e.to_string())),
                };
            let report = review_manifest(&dir, &manifest);
            let mut warnings = report.errors;
            warnings.extend(report.warnings);
            if let Some(existing) = map.get_mut(&id) {
                existing.warnings = warnings.clone();
                existing.instructions = instructions;
                existing.instructions_error = instructions_error;
                existing.themes = themes;
                existing.theme_error = theme_error;
                existing.manifest = manifest;
                existing.removable = removable;
                existing.dir = dir;
            } else {
                let state = if disabled {
                    PluginState::Disabled
                } else {
                    PluginState::Stopped
                };
                map.insert(
                    id,
                    Entry {
                        manifest,
                        dir,
                        removable,
                        updating: false,
                        state,
                        error: None,
                        proc: None,
                        gen_seq: 0,
                        crashes: 0,
                        restart_at: None,
                        themes,
                        theme_error,
                        warnings,
                        instructions,
                        instructions_error,
                    },
                );
            }
        }
    }

    pub fn list(&self, daemon: &Daemon) -> Vec<PluginInfo> {
        let empty = self
            .plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        if empty {
            self.discover(daemon);
        }
        let mut infos: Vec<PluginInfo> = self
            .plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(Entry::info)
            .collect();
        for info in &mut infos {
            let version = |folder: &str| {
                let dir = Self::kept_dir(daemon, folder, &info.id)?;
                let raw = fs::read_to_string(dir.join("plugin.toml")).ok()?;
                Some(toml::from_str::<Manifest>(&raw).ok()?.version)
            };
            info.pending_version = version(PENDING_DIR);
            info.previous_version = version(BACKUP_DIR);
        }
        apply_keybinding_conflicts(&mut infos);
        infos
    }

    /// Instruções dos plugins ligados, como `(id, texto)` em ordem de id.
    pub fn agent_instructions(&self, daemon: &Daemon) -> Vec<(String, String)> {
        let empty = self
            .plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        if empty {
            self.discover(daemon);
        }
        self.plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, e)| e.state != PluginState::Disabled && !e.instructions.is_empty())
            .map(|(id, e)| (id.clone(), e.instructions.clone()))
            .collect()
    }

    pub fn status_items(&self) -> Vec<PluginStatusItem> {
        self.status_items
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    fn clear_status_items(&self, plugin_id: &str) {
        let mut items = self.status_items.lock().unwrap_or_else(|e| e.into_inner());
        let before = items.len();
        items.retain(|(pid, _), _| pid != plugin_id);
        if items.len() != before {
            let snapshot: Vec<PluginStatusItem> = items.values().cloned().collect();
            drop(items);
            self.emit("status_updated", json!({ "items": snapshot }));
        }
    }

    /// Envia notificação `event/dispatch` para plugins `Running` que assinaram `event`.
    pub fn dispatch_event(&self, event: &str, payload: Value) {
        let targets: Vec<mpsc::UnboundedSender<String>> = self
            .plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|e| {
                e.state == PluginState::Running
                    && e.manifest.contributes.events.iter().any(|ev| ev == event)
            })
            .filter_map(|e| e.proc.as_ref().map(|p| p.tx.clone()))
            .collect();
        if targets.is_empty() {
            return;
        }
        let line = json!({
            "jsonrpc": "2.0",
            "method": "event/dispatch",
            "params": {
                "event": event,
                "payload": payload,
            }
        })
        .to_string();
        for tx in targets {
            let _ = tx.send(line.clone());
        }
    }

    pub fn blocks(&self) -> Vec<PluginBlockInstance> {
        self.blocks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// Remove um plugin instalado pelo usuário (`<config_dir>/plugins/<id>`) com validação estrita.
    pub fn delete(&self, daemon: &Daemon, plugin_id: &str) -> Result<Vec<PluginInfo>> {
        ensure!(
            valid_id(plugin_id),
            tr!("plugin_id inválido", "invalid plugin_id")
        );
        let user_dir = Self::user_plugins_dir(daemon).context(tr!(
            "diretório de plugins do usuário indisponível",
            "user plugins directory unavailable"
        ))?;
        let canon_user = user_dir.canonical().context(tr!(
            "diretório de plugins do usuário não encontrado",
            "user plugins directory not found"
        ))?;
        let dir = {
            let map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
            let entry = map.get(plugin_id).with_context(|| {
                trf!(
                    "plugin não encontrado: {plugin_id}",
                    "plugin not found: {plugin_id}"
                )
            })?;
            ensure!(
                entry.removable,
                trf!(
                    "plugin {plugin_id} não pode ser removido pelo usuário",
                    "plugin {plugin_id} cannot be removed by the user"
                )
            );
            entry.dir.clone()
        };
        let canon_dir = dir.canonical().with_context(|| {
            trf!(
                "diretório do plugin não encontrado: {}",
                "plugin directory not found: {}",
                dir.display()
            )
        })?;
        ensure!(
            !fs::symlink_metadata(&dir)?.file_type().is_symlink()
                && canon_dir.parent() == Some(canon_user.as_path()),
            tr!(
                "não é permitido remover plugin por link simbólico ou pasta aninhada",
                "removing a plugin through a symbolic link or nested folder is not allowed"
            )
        );
        ensure!(
            canon_dir.starts_with(&canon_user) && canon_dir != canon_user,
            tr!(
                "caminho do plugin fora da pasta do usuário",
                "plugin path is outside the user folder"
            )
        );

        self.stop_proc(plugin_id);
        self.blocks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, b| b.plugin_id != plugin_id);
        self.slot_roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, (pid, _)| pid != plugin_id);
        self.last_slot_sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(pid, _), _| pid != plugin_id);
        self.plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(plugin_id);

        fs::remove_dir_all(&dir).with_context(|| {
            trf!(
                "remover pasta do plugin {}",
                "remove plugin folder {}",
                canon_dir.display()
            )
        })?;
        for folder in [PENDING_DIR, BACKUP_DIR] {
            if let Some(dir) = Self::kept_dir(daemon, folder, plugin_id) {
                let _ = fs::remove_dir_all(dir);
            }
        }
        let _ = daemon.db().execute(
            "DELETE FROM plugin_kv WHERE plugin_id = ?1 OR (plugin_id = 'flux' AND key = ?2)",
            params![plugin_id, format!("disabled:{plugin_id}")],
        );
        let _ = daemon.db().execute(
            "DELETE FROM plugin_kv WHERE plugin_id = 'flux' AND key = ?1",
            params![format!("github:{plugin_id}")],
        );

        self.discover(daemon);
        let list = self.list(daemon);
        self.emit("reloaded", json!({}));
        Ok(list)
    }

    pub fn slots(&self) -> Vec<PluginSlotInfo> {
        self.plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|e| e.state != PluginState::Disabled)
            .flat_map(|e| {
                e.manifest
                    .contributes
                    .slots
                    .iter()
                    .map(|spec| PluginSlotInfo {
                        plugin_id: e.manifest.id.clone(),
                        plugin_name: e.manifest.name.clone(),
                        spec: spec.clone(),
                    })
            })
            .collect()
    }

    fn stop_proc(&self, id: &str) {
        self.clear_status_items(id);
        self.last_slot_sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(pid, _), _| pid != id);
        let proc = {
            let mut map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
            map.get_mut(id).and_then(|e| {
                if e.state != PluginState::Disabled {
                    e.state = PluginState::Stopped;
                }
                e.restart_at = None;
                e.proc.take()
            })
        };
        if let Some(proc) = proc {
            *proc.stopping.lock().unwrap_or_else(|e| e.into_inner()) = true;
            proc.pending.close();
            let _ = proc.tx.send(
                json!({"jsonrpc": "2.0", "method": "lpp/shutdown", "params": {}}).to_string(),
            );
            // Dá ao plugin a chance de sair sozinho antes do SIGKILL.
            let deadline = Instant::now() + Duration::from_millis(300);
            loop {
                let mut child = proc.child.lock().unwrap_or_else(|e| e.into_inner());
                if !matches!(child.try_wait(), Ok(None)) {
                    break;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                drop(child);
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    pub fn shutdown_all(&self) {
        let ids: Vec<String> = self
            .plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        for id in ids {
            self.stop_proc(&id);
        }
    }

    fn report_crash(&self, daemon: &Arc<Daemon>, plugin_id: &str, gen_id: u64, error: String) {
        let (info, delay) = {
            let mut map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = map.get_mut(plugin_id) else {
                return;
            };
            if entry.gen_seq != gen_id || entry.proc.is_none() {
                return;
            }
            entry.proc = None;
            entry.state = PluginState::Crashed;
            entry.error = Some(error);
            entry.crashes = entry.crashes.saturating_add(1);
            let delay = restart_delay(entry.crashes);
            entry.restart_at = delay.map(|delay| Instant::now() + delay);
            let info = entry.info();
            (info, delay)
        };
        self.clear_status_items(plugin_id);
        let mut data = serde_json::to_value(&info).unwrap_or_default();
        if let Value::Object(fields) = &mut data {
            fields.insert("plugin_id".into(), json!(plugin_id));
        }
        self.emit("state", data);
        if let Some(delay) = delay {
            let d2 = Arc::clone(daemon);
            let pid = plugin_id.to_owned();
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                let still_crashed = d2
                    .plugins
                    .plugins
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&pid)
                    .is_some_and(|e| {
                        e.gen_seq == gen_id && e.state == PluginState::Crashed && e.proc.is_none()
                    });
                if still_crashed {
                    let _ = d2.plugins.ensure_running(&d2, &pid);
                }
            });
        }
    }

    /// Item na barra só existe com o processo no ar: sobe sem esperar uma ação do usuário.
    pub(crate) fn start_status_plugins(&self, daemon: &Arc<Daemon>) {
        let ids: Vec<String> = {
            let map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
            map.iter()
                .filter(|(_, e)| {
                    e.state != PluginState::Disabled
                        && e.proc.is_none()
                        && !e.manifest.command.is_empty()
                        && !e.manifest.contributes.status_items.is_empty()
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in ids {
            let daemon = Arc::clone(daemon);
            std::thread::spawn(move || {
                if let Err(error) = daemon.plugins.ensure_running(&daemon, &id) {
                    eprintln!("plugin {id}: {error:#}");
                }
            });
        }
    }

    fn ensure_running(&self, daemon: &Arc<Daemon>, id: &str) -> Result<RpcHandle> {
        let timeout = rpc_timeout(daemon);
        // O lock vai até o handshake: impede dois processos do mesmo plugin e
        // garante que o init use a mesma geração de tx/pending.
        let mut map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map
            .get_mut(id)
            .with_context(|| trf!("plugin não encontrado: {id}", "plugin not found: {id}"))?;
        ensure!(
            entry.state != PluginState::Disabled,
            trf!("plugin {id} está desativado", "plugin {id} is disabled")
        );
        ensure!(
            !entry.updating,
            trf!(
                "plugin {id} está sendo atualizado",
                "plugin {id} is being updated"
            )
        );
        if let Some(proc) = &entry.proc {
            return Ok(proc.handle());
        }
        if entry.state == PluginState::Crashed {
            match crashed_start_block(entry.crashes, entry.restart_at, Instant::now()) {
                Some(CrashedStartBlock::Limit) => bail!(trf!(
                    "plugin {id} atingiu o limite de {MAX_AUTO_RESTARTS} reinícios automáticos; use plugin.restart",
                    "plugin {id} reached the limit of {MAX_AUTO_RESTARTS} automatic restarts; use plugin.restart"
                )),
                Some(CrashedStartBlock::Backoff) => {
                    bail!(trf!(
                        "plugin {id} aguarda o backoff de reinício",
                        "plugin {id} is waiting for the restart backoff"
                    ))
                }
                None => {}
            }
        }

        let logs = daemon
            .paths
            .scrollback
            .parent()
            .context(tr!("diretório de estado", "state directory"))?
            .join("logs");
        fs::create_dir_all(&logs)?;
        let log_path = logs.join(format!("plugin-{id}.log"));
        let log =
            fs::File::create(&log_path).with_context(|| format!("criar {}", log_path.display()))?;
        let data_dir = daemon
            .paths
            .worktrees
            .parent()
            .context(tr!("diretório de dados", "data directory"))?
            .join("plugins-data")
            .join(id);
        fs::create_dir_all(&data_dir)?;

        let program = entry.manifest.command.first().context(tr!(
            "comando vazio no plugin.toml",
            "empty command in plugin.toml"
        ))?;
        let program = flux_protocol::os::plugin_program(program);
        let mut child = Command::new(program)
            .args(&entry.manifest.command[1..])
            .current_dir(&entry.dir)
            .env("FLUX_SOCKET", daemon.socket())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .with_context(|| format!("iniciar plugin {id} ({program})"))?;
        let mut stdin = child
            .stdin
            .take()
            .context(tr!("stdin do plugin", "plugin stdin"))?;
        let stdout = child
            .stdout
            .take()
            .context(tr!("stdout do plugin", "plugin stdout"))?;

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let child = Arc::new(Mutex::new(child));
        let stopping = Arc::new(Mutex::new(false));
        let pending = Arc::new(RpcWatchdog::default());
        let plugin_dir = entry.dir.clone();
        entry.gen_seq += 1;
        let gen_id = entry.gen_seq;
        entry.state = PluginState::Running;
        entry.error = None;
        entry.restart_at = None;
        entry.proc = Some(RunningProc {
            tx: tx.clone(),
            child: Arc::clone(&child),
            stopping: Arc::clone(&stopping),
            pending: Arc::clone(&pending),
        });
        let handle = RpcHandle {
            tx: tx.clone(),
            pending: Arc::clone(&pending),
        };

        // Thread de escrita no stdin (NDJSON).
        std::thread::spawn(move || {
            while let Some(line) = rx.blocking_recv() {
                if stdin.write_all(line.as_bytes()).is_err()
                    || stdin.write_all(b"\n").is_err()
                    || stdin.flush().is_err()
                {
                    break;
                }
            }
        });

        // Handshake é enfileirado e acompanhado ainda sob o lock, na mesma geração.
        let init_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        send_rpc_request(
            &handle,
            timeout,
            init_id,
            "lpp/initialize",
            json!({
                "flux_version": env!("CARGO_PKG_VERSION"),
                "lpp_version": "1.0",
                "plugin_dir": plugin_dir,
                "data_dir": data_dir,
            }),
        );
        drop(map);

        // Thread leitora do stdout (NDJSON: plugin -> daemon).
        let daemon_clone = Arc::clone(daemon);
        let plugin_id = id.to_owned();
        let tx_reply = tx.clone();
        let reader_pending = Arc::clone(&pending);
        let monitor_child = Arc::clone(&child);
        let monitor_stopping = Arc::clone(&stopping);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(msg) = serde_json::from_str::<Value>(line.trim()) {
                    if msg.get("method").is_none()
                        && let Some(req_id) = msg.get("id").and_then(Value::as_u64)
                    {
                        reader_pending.complete(req_id);
                    }
                    daemon_clone.plugins.handle_plugin_message(
                        &daemon_clone,
                        &plugin_id,
                        msg,
                        &tx_reply,
                    );
                }
            }
            reader_pending.close();
            // Sem stdout não há mais protocolo: encerra mesmo que o processo siga vivo.
            std::thread::sleep(Duration::from_millis(50));
            let status = {
                let mut child = child.lock().unwrap_or_else(|e| e.into_inner());
                let _ = child.kill();
                child.wait().ok().and_then(|s| s.code())
            };
            if *stopping.lock().unwrap_or_else(|e| e.into_inner()) {
                return;
            }
            let last_line = fs::read_to_string(&log_path).ok().and_then(|text| {
                text.lines()
                    .rev()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .map(str::to_owned)
            });
            let error = match (last_line, status) {
                (Some(line), _) => line,
                (None, Some(code)) => trf!(
                    "plugin encerrou com código {code}",
                    "plugin exited with code {code}"
                ),
                (None, None) => "plugin encerrado inesperadamente".into(),
            };
            daemon_clone
                .plugins
                .report_crash(&daemon_clone, &plugin_id, gen_id, error);
        });

        // Watchdog de RPC: plugin que não responde dentro de `plugins.rpc_timeout_ms` cai.
        let monitor_daemon = Arc::clone(daemon);
        let monitor_id = id.to_owned();
        let monitor_pending = Arc::clone(&pending);
        std::thread::spawn(move || {
            let Some(expired) = monitor_pending.wait_expired() else {
                return;
            };
            *monitor_stopping.lock().unwrap_or_else(|e| e.into_inner()) = true;
            monitor_pending.close();
            {
                let mut child = monitor_child.lock().unwrap_or_else(|e| e.into_inner());
                let _ = child.kill();
                let _ = child.wait();
            }
            let error = trf!(
                "plugin não respondeu `{}` em {} ms (rpc_timeout_ms)",
                "plugin did not answer `{}` within {} ms (rpc_timeout_ms)",
                expired.method,
                expired.timeout_ms
            );
            monitor_daemon
                .plugins
                .report_crash(&monitor_daemon, &monitor_id, gen_id, error);
        });

        self.reopen_ui_blocks(daemon, id, &handle);
        self.emit("state", json!({"plugin_id": id, "state": "running"}));
        Ok(handle)
    }

    fn handle_plugin_message(
        &self,
        daemon: &Daemon,
        plugin_id: &str,
        msg: Value,
        reply_tx: &mpsc::UnboundedSender<String>,
    ) {
        let Some(method) = msg["method"].as_str() else {
            return;
        };
        let id = msg.get("id").cloned();
        let params = &msg["params"];
        let result: Result<Value> = match method {
            "ui/update" => {
                let block_id = params["block_instance_id"].as_str().unwrap_or_default();
                let root = params["root"].clone();
                // Teto de 512 KiB por payload de UI para nenhum plugin afogar o IPC/GPUI.
                if root.to_string().len() > 512 * 1024 {
                    Err(anyhow::anyhow!(tr!(
                        "ui/update excede o limite de 512 KiB",
                        "ui/update exceeds the 512 KiB limit"
                    )))
                } else {
                    let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(inst) = blocks.get_mut(block_id)
                        && inst.plugin_id == plugin_id
                        && inst.root.as_ref() != Some(&root)
                    {
                        inst.root = Some(root);
                        let updated = inst.clone();
                        drop(blocks);
                        self.emit(
                            "block_updated",
                            serde_json::to_value(updated).unwrap_or_default(),
                        );
                    }
                    Ok(json!({"ok": true}))
                }
            }
            "slot/update" => {
                let slot_str = params["slot"].as_str().unwrap_or_default();
                let root = params["root"].clone();
                if let Some(slot) = SlotKind::parse(slot_str) {
                    if root.to_string().len() > 512 * 1024 {
                        Err(anyhow::anyhow!(tr!(
                            "slot/update excede o limite de 512 KiB",
                            "slot/update exceeds the 512 KiB limit"
                        )))
                    } else {
                        let declares = self
                            .plugins
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(plugin_id)
                            .is_some_and(|e| {
                                e.manifest.contributes.slots.iter().any(|s| s.slot == slot)
                            });
                        if !declares {
                            Err(anyhow::anyhow!(trf!(
                                "plugin {plugin_id} não declara o slot {slot_str}",
                                "plugin {plugin_id} does not declare the slot {slot_str}"
                            )))
                        } else {
                            let mut roots =
                                self.slot_roots.lock().unwrap_or_else(|e| e.into_inner());
                            let unchanged = roots
                                .get(&slot)
                                .is_some_and(|(pid, prev)| pid == plugin_id && prev == &root);
                            if !unchanged {
                                roots.insert(slot, (plugin_id.to_owned(), root.clone()));
                                drop(roots);
                                self.emit(
                                    "slot_updated",
                                    json!({
                                        "plugin_id": plugin_id,
                                        "slot": slot,
                                        "root": root,
                                    }),
                                );
                            }
                            Ok(json!({"ok": true}))
                        }
                    }
                } else {
                    Err(anyhow::anyhow!("slot desconhecido: {slot_str}"))
                }
            }
            "app/action" => {
                let action = params["action"].as_str().unwrap_or_default();
                if !ALLOWED_APP_ACTIONS.contains(&action) {
                    Err(anyhow::anyhow!(trf!(
                        "app/action não permitida: {action}",
                        "app/action not allowed: {action}"
                    )))
                } else {
                    let payload = params.get("payload").cloned().unwrap_or(Value::Null);
                    self.emit(
                        "app_action",
                        json!({
                            "plugin_id": plugin_id,
                            "action": action,
                            "payload": payload,
                        }),
                    );
                    Ok(json!({"ok": true}))
                }
            }
            "kv/get" => {
                let key = params["key"].as_str().unwrap_or_default();
                kv_get(daemon, plugin_id, key).map(|value| json!({"value": value}))
            }
            "kv/set" => {
                let key = params["key"].as_str().unwrap_or_default();
                kv_set(daemon, plugin_id, key, &params["value"]).map(|()| json!({"ok": true}))
            }
            "status/set" => {
                let item_id = params["item_id"].as_str().unwrap_or_default();
                let declared = self
                    .plugins
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(plugin_id)
                    .is_some_and(|e| {
                        e.manifest
                            .contributes
                            .status_items
                            .iter()
                            .any(|s| s.id == item_id)
                    });
                if !declared {
                    Err(anyhow::anyhow!(trf!(
                        "plugin {plugin_id} não declara status_item {item_id}",
                        "plugin {plugin_id} does not declare status_item {item_id}"
                    )))
                } else {
                    let visible = params
                        .get("visible")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let raw_text = params["text"].as_str().unwrap_or_default();
                    let key = (plugin_id.to_owned(), item_id.to_owned());
                    let mut items = self.status_items.lock().unwrap_or_else(|e| e.into_inner());
                    if !visible || raw_text.trim().is_empty() {
                        if items.remove(&key).is_some() {
                            let snapshot: Vec<PluginStatusItem> = items.values().cloned().collect();
                            drop(items);
                            self.emit("status_updated", json!({ "items": snapshot }));
                        }
                    } else {
                        let text = truncate_chars(raw_text.trim(), MAX_STATUS_TEXT_CHARS);
                        let raw_tone = params["tone"].as_str().unwrap_or("neutral");
                        let tone = if STATUS_TONES.contains(&raw_tone) {
                            raw_tone
                        } else {
                            "neutral"
                        };
                        let tooltip = params
                            .get("tooltip")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty());
                        let command_id = params
                            .get("command_id")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty());
                        let item = PluginStatusItem {
                            plugin_id: plugin_id.to_owned(),
                            item_id: item_id.to_owned(),
                            text,
                            tone: tone.to_owned(),
                            tooltip,
                            command_id,
                        };
                        if items.get(&key) != Some(&item) {
                            items.insert(key, item);
                            let snapshot: Vec<PluginStatusItem> = items.values().cloned().collect();
                            drop(items);
                            self.emit("status_updated", json!({ "items": snapshot }));
                        }
                    }
                    Ok(json!({"ok": true}))
                }
            }
            "notify/push" => {
                let raw_title = params["title"].as_str().unwrap_or_default().trim();
                if raw_title.is_empty() {
                    Ok(json!({"ok": false, "ignored": "empty_title"}))
                } else {
                    let allowed = {
                        let now = Instant::now();
                        let mut map = self.notify_times.lock().unwrap_or_else(|e| e.into_inner());
                        let q = map.entry(plugin_id.to_owned()).or_default();
                        while q
                            .front()
                            .is_some_and(|t| now.duration_since(*t) >= NOTIFY_WINDOW)
                        {
                            q.pop_front();
                        }
                        if q.len() >= MAX_NOTIFIES_PER_WINDOW {
                            false
                        } else {
                            q.push_back(now);
                            true
                        }
                    };
                    if allowed {
                        let raw_level = params["level"].as_str().unwrap_or("info");
                        let level = if NOTIFY_LEVELS.contains(&raw_level) {
                            raw_level
                        } else {
                            "info"
                        };
                        let notif = PluginNotification {
                            id: format!("ntf_{}", self.next_id.fetch_add(1, Ordering::Relaxed)),
                            plugin_id: plugin_id.to_owned(),
                            title: truncate_chars(raw_title, MAX_NOTIFY_TITLE_CHARS),
                            body: params
                                .get("body")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| truncate_chars(s, MAX_NOTIFY_BODY_CHARS)),
                            level: level.to_owned(),
                            workspace_id: params
                                .get("workspace_id")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                        };
                        self.emit("notification", json!({ "notification": notif }));
                        Ok(json!({"ok": true}))
                    } else {
                        Ok(json!({"ok": false, "ignored": "rate_limited"}))
                    }
                }
            }
            "workspace/list" => daemon.workspace_call("workspace.list", json!({})),
            _ => Err(anyhow::anyhow!(trf!(
                "método LPP não suportado: {method}",
                "unsupported LPP method: {method}"
            ))),
        };
        if let Some(req_id) = id {
            let resp = match result {
                Ok(res) => json!({"jsonrpc": "2.0", "id": req_id, "result": res}),
                Err(err) => {
                    json!({"jsonrpc": "2.0", "id": req_id, "error": {"code": -32000, "message": err.to_string()}})
                }
            };
            let _ = reply_tx.send(resp.to_string());
        }
    }

    fn reopen_ui_blocks(&self, daemon: &Daemon, plugin_id: &str, handle: &RpcHandle) {
        let timeout = rpc_timeout(daemon);
        let reopen: Vec<PluginBlockInstance> = self
            .blocks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|b| b.plugin_id == plugin_id && b.kind == "ui")
            .cloned()
            .collect();
        for inst in reopen {
            let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let ws = Self::workspace_payload(daemon, inst.workspace_id.as_deref());
            send_rpc_request(
                handle,
                timeout,
                req_id,
                "block/open",
                json!({
                    "block_instance_id": inst.id,
                    "block_id": inst.block_id,
                    "workspace": ws,
                }),
            );
        }
    }

    fn workspace_payload(daemon: &Daemon, workspace_id: Option<&str>) -> Value {
        let Some(ws_id) = workspace_id else {
            return Value::Null;
        };
        crate::workspace::find(&daemon.db(), ws_id)
            .ok()
            .and_then(|w| serde_json::to_value(w).ok())
            .unwrap_or(Value::Null)
    }

    pub(crate) fn call(&self, daemon: &Arc<Daemon>, method: &str, params: Value) -> Result<Value> {
        let _github_operation = if matches!(
            method,
            "plugin.github_install"
                | "plugin.install_local"
                | "plugin.github_check"
                | "plugin.github_update"
                | "plugin.apply_update"
                | "plugin.rollback"
                | "plugin.delete"
                | "plugin.enable"
                | "plugin.disable"
                | "plugin.restart"
        ) {
            Some(self.github_ops.try_lock().map_err(|_| {
                anyhow::anyhow!(tr!(
                    "outra operação de plugin está em andamento",
                    "another plugin operation is in progress"
                ))
            })?)
        } else {
            None
        };
        Ok(match method {
            "plugin.github_install" => self.install_github(
                daemon,
                params["url"]
                    .as_str()
                    .context(tr!("faltou URL", "missing URL"))?,
            )?,
            "plugin.install_local" => self.install_local(
                daemon,
                params["path"]
                    .as_str()
                    .context(tr!("faltou o caminho", "missing path"))?,
            )?,
            "plugin.github_check" => json!(self.github_check_all(daemon)),
            "plugin.github_update" => self.github_update(
                daemon,
                params["plugin_id"]
                    .as_str()
                    .context(tr!("faltou plugin_id", "missing plugin_id"))?,
            )?,
            "plugin.apply_update" | "plugin.rollback" => self.swap_version(
                daemon,
                params["plugin_id"]
                    .as_str()
                    .context(tr!("faltou plugin_id", "missing plugin_id"))?,
                if method == "plugin.rollback" {
                    BACKUP_DIR
                } else {
                    PENDING_DIR
                },
            )?,
            "plugin.list" => serde_json::to_value(self.list(daemon))?,
            "plugin.blocks" => serde_json::to_value(self.blocks())?,
            "plugin.slots" => serde_json::to_value(self.slots())?,
            "plugin.status_items" => serde_json::to_value(self.status_items())?,
            "plugin.focus_changed" => {
                self.dispatch_event("focus.changed", params);
                json!({})
            }
            "plugin.slot_state" => {
                let state = params.get("state").cloned().unwrap_or(Value::Null);
                if let Some(active) = params["active"].as_object() {
                    for (slot_str, key_val) in active {
                        let Some(key) = key_val.as_str() else {
                            continue;
                        };
                        let Some((plugin_id, slot_id)) = key.split_once('/') else {
                            continue;
                        };
                        let cache_key = (plugin_id.to_owned(), slot_str.clone());
                        let unchanged = self
                            .last_slot_sent
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&cache_key)
                            .is_some_and(|prev| prev == &state);
                        if unchanged {
                            continue;
                        }
                        if let Ok(handle) = self.ensure_running(daemon, plugin_id) {
                            self.last_slot_sent
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(cache_key, state.clone());
                            let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                            let timeout = rpc_timeout(daemon);
                            send_rpc_request(
                                &handle,
                                timeout,
                                req_id,
                                "slot/render",
                                json!({
                                    "slot": slot_str,
                                    "slot_id": slot_id,
                                    "state": state,
                                }),
                            );
                        }
                    }
                }
                json!({})
            }
            "plugin.slot_action" => {
                let plugin_id = params["plugin_id"]
                    .as_str()
                    .context(tr!("faltou plugin_id", "missing plugin_id"))?;
                let slot = params["slot"]
                    .as_str()
                    .context(tr!("faltou slot", "missing slot"))?;
                let action_id = params["action_id"]
                    .as_str()
                    .context(tr!("faltou action_id", "missing action_id"))?;
                let handle = self.ensure_running(daemon, plugin_id)?;
                let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let timeout = rpc_timeout(daemon);
                send_rpc_request(
                    &handle,
                    timeout,
                    req_id,
                    "slot/action",
                    json!({
                        "slot": slot,
                        "action_id": action_id,
                        "payload": params.get("payload").cloned().unwrap_or(Value::Null),
                    }),
                );
                json!({})
            }
            "plugin.disable_slots" => {
                let targets: Vec<String> = self
                    .plugins
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .filter(|e| {
                        e.state != PluginState::Disabled && !e.manifest.contributes.slots.is_empty()
                    })
                    .map(|e| e.manifest.id.clone())
                    .collect();
                for id in &targets {
                    let _ = kv_set(daemon, "flux", &format!("disabled:{id}"), &json!(true));
                    self.stop_proc(id);
                    self.blocks
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .retain(|_, b| b.plugin_id != *id);
                    self.slot_roots
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .retain(|_, (pid, _)| pid != id);
                    self.last_slot_sent
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .retain(|(pid, _), _| pid != id);
                    if let Some(entry) = self
                        .plugins
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_mut(id)
                    {
                        entry.state = PluginState::Disabled;
                        entry.error = None;
                        entry.crashes = 0;
                        entry.restart_at = None;
                    }
                    self.emit(
                        "state",
                        json!({"plugin_id": id, "state": PluginState::Disabled}),
                    );
                }
                json!({"disabled": targets})
            }
            "plugin.reload" => {
                self.discover(daemon);
                self.emit("reloaded", json!({}));
                serde_json::to_value(self.list(daemon))?
            }
            "plugin.delete" => {
                let id = params["plugin_id"]
                    .as_str()
                    .context(tr!("faltou plugin_id", "missing plugin_id"))?;
                serde_json::to_value(self.delete(daemon, id)?)?
            }
            "plugin.enable" | "plugin.disable" => {
                let id = params["plugin_id"]
                    .as_str()
                    .context(tr!("faltou plugin_id", "missing plugin_id"))?;
                ensure!(valid_id(id), tr!("plugin_id inválido", "invalid plugin_id"));
                let disable = method == "plugin.disable";
                kv_set(daemon, "flux", &format!("disabled:{id}"), &json!(disable))?;
                if !disable {
                    // Recarrega manifesto/temas do disco ao ativar para refletir edições sem reiniciar.
                    self.discover(daemon);
                } else {
                    self.unload(id);
                }
                let state = if disable {
                    PluginState::Disabled
                } else {
                    PluginState::Stopped
                };
                if let Some(entry) = self
                    .plugins
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(id)
                    && (disable || entry.state == PluginState::Disabled)
                {
                    entry.state = state;
                    entry.error = None;
                    entry.crashes = 0;
                    entry.restart_at = None;
                }
                self.emit("state", json!({"plugin_id": id, "state": state}));
                if !disable {
                    self.start_status_plugins(daemon);
                }
                json!({})
            }
            "plugin.restart" => {
                let id = params["plugin_id"]
                    .as_str()
                    .context(tr!("faltou plugin_id", "missing plugin_id"))?;
                if let Some(entry) = self
                    .plugins
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(id)
                {
                    entry.crashes = 0;
                    entry.restart_at = None;
                }
                self.stop_proc(id);
                self.ensure_running(daemon, id)?;
                json!({})
            }
            "plugin.command_exec" => {
                let plugin_id = params["plugin_id"]
                    .as_str()
                    .context(tr!("faltou plugin_id", "missing plugin_id"))?;
                let command_id = params["command_id"]
                    .as_str()
                    .context(tr!("faltou command_id", "missing command_id"))?;
                let ws_id = params["workspace_id"].as_str();
                let handle = self.ensure_running(daemon, plugin_id)?;
                let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let ws = Self::workspace_payload(daemon, ws_id);
                let timeout = rpc_timeout(daemon);
                send_rpc_request(
                    &handle,
                    timeout,
                    req_id,
                    "command/execute",
                    json!({
                        "command_id": command_id,
                        "workspace": ws,
                        "args": params.get("args").cloned().unwrap_or(Value::Null),
                    }),
                );
                json!({})
            }
            "plugin.block_open" => {
                let plugin_id = params["plugin_id"]
                    .as_str()
                    .context(tr!("faltou plugin_id", "missing plugin_id"))?;
                let block_id = params["block_id"]
                    .as_str()
                    .context(tr!("faltou block_id", "missing block_id"))?;
                let ws_id = params["workspace_id"].as_str().map(str::to_owned);
                let (spec, cmd) = {
                    let map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
                    let entry = map.get(plugin_id).with_context(|| {
                        trf!(
                            "plugin não encontrado: {plugin_id}",
                            "plugin not found: {plugin_id}"
                        )
                    })?;
                    let spec = entry
                        .manifest
                        .contributes
                        .blocks
                        .iter()
                        .find(|b| b.id == block_id)
                        .cloned()
                        .with_context(|| {
                            trf!(
                                "bloco {block_id} não encontrado em {plugin_id}",
                                "block {block_id} not found in {plugin_id}"
                            )
                        })?;
                    ensure!(
                        entry.state != PluginState::Disabled,
                        trf!(
                            "plugin {plugin_id} está desativado",
                            "plugin {plugin_id} is disabled"
                        )
                    );
                    // O terminal roda no workspace: arquivos do plugin viram caminho absoluto.
                    let command: Vec<String> = entry
                        .manifest
                        .command
                        .iter()
                        .map(|arg| {
                            let file = entry.dir.join(arg);
                            if file.is_file() {
                                file.to_string_lossy().into_owned()
                            } else {
                                arg.clone()
                            }
                        })
                        .collect();
                    (spec, command)
                };
                let inst_id = format!("pblk_{}", self.next_id.fetch_add(1, Ordering::Relaxed));
                if spec.kind == "tui" {
                    let cwd = ws_id
                        .as_deref()
                        .map(|id| crate::workspace::find(&daemon.db(), id))
                        .transpose()?
                        .map(|w| w.path);
                    let term = daemon.create_terminal(
                        CreateTerminal {
                            command: cmd,
                            workspace_id: ws_id.clone(),
                            cwd,
                            cols: 80,
                            rows: 24,
                        },
                        &[("FLUX_WORKSPACE_ID", ws_id.as_deref().unwrap_or_default())],
                    )?;
                    let inst = PluginBlockInstance {
                        id: inst_id,
                        plugin_id: plugin_id.to_owned(),
                        block_id: block_id.to_owned(),
                        title: spec.title,
                        workspace_id: ws_id,
                        kind: "tui".into(),
                        terminal_id: Some(term.id.clone()),
                        root: None,
                    };
                    return Ok(serde_json::to_value(inst)?);
                }
                let handle = self.ensure_running(daemon, plugin_id)?;
                let inst = PluginBlockInstance {
                    id: inst_id.clone(),
                    plugin_id: plugin_id.to_owned(),
                    block_id: block_id.to_owned(),
                    title: spec.title,
                    workspace_id: ws_id.clone(),
                    kind: "ui".into(),
                    terminal_id: None,
                    root: None,
                };
                self.blocks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(inst_id.clone(), inst.clone());
                let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let ws = Self::workspace_payload(daemon, ws_id.as_deref());
                let timeout = rpc_timeout(daemon);
                send_rpc_request(
                    &handle,
                    timeout,
                    req_id,
                    "block/open",
                    json!({
                        "block_instance_id": inst_id,
                        "block_id": block_id,
                        "workspace": ws,
                    }),
                );
                serde_json::to_value(inst)?
            }
            "plugin.block_action" => {
                let block_instance_id = params["block_instance_id"]
                    .as_str()
                    .context(tr!("faltou block_instance_id", "missing block_instance_id"))?;
                let action_id = params["action_id"]
                    .as_str()
                    .context(tr!("faltou action_id", "missing action_id"))?;
                let plugin_id = self
                    .blocks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(block_instance_id)
                    .map(|b| b.plugin_id.clone())
                    .with_context(|| {
                        trf!(
                            "bloco não encontrado: {block_instance_id}",
                            "block not found: {block_instance_id}"
                        )
                    })?;
                let handle = self.ensure_running(daemon, &plugin_id)?;
                let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let timeout = rpc_timeout(daemon);
                send_rpc_request(
                    &handle,
                    timeout,
                    req_id,
                    "block/action",
                    json!({
                        "block_instance_id": block_instance_id,
                        "action_id": action_id,
                        "payload": params.get("payload").cloned().unwrap_or(Value::Null),
                    }),
                );
                json!({})
            }
            "plugin.block_close" => {
                let block_instance_id = params["block_instance_id"]
                    .as_str()
                    .context(tr!("faltou block_instance_id", "missing block_instance_id"))?;
                let removed = self
                    .blocks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(block_instance_id);
                if let Some(inst) = removed {
                    let tx = {
                        let map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
                        map.get(&inst.plugin_id)
                            .and_then(|e| e.proc.as_ref().map(|p| p.tx.clone()))
                    };
                    if let Some(tx) = tx {
                        let _ = tx.send(
                            json!({
                                "jsonrpc": "2.0",
                                "method": "block/close",
                                "params": { "block_instance_id": block_instance_id }
                            })
                            .to_string(),
                        );
                    }
                }
                json!({})
            }
            _ => bail!(trf!(
                "método plugin desconhecido: {method}",
                "unknown plugin method: {method}"
            )),
        })
    }
}

#[cfg(test)]
mod github_url_tests {
    use super::github_repository_url;

    #[test]
    fn accepts_only_github_repository_roots() {
        assert_eq!(
            github_repository_url("https://github.com/org/plugin.git/").unwrap(),
            "https://github.com/org/plugin.git"
        );
        for url in [
            "https://github.com/org/plugin/tree/main",
            "https://github.com.evil.org/org/plugin",
            "https://github.com/org/plugin?x=1",
            "file:///tmp/plugin",
            "https://github.com/../plugin",
        ] {
            assert!(github_repository_url(url).is_err(), "{url}");
        }
    }
}

#[cfg(test)]
mod rpc_tests {
    use super::*;

    #[test]
    fn auto_restart_backoff_matches_spec_and_stops_after_three() {
        assert_eq!(restart_delay(0), None);
        assert_eq!(restart_delay(1), Some(Duration::from_millis(1_000)));
        assert_eq!(restart_delay(2), Some(Duration::from_millis(3_000)));
        assert_eq!(restart_delay(3), Some(Duration::from_millis(10_000)));
        assert_eq!(restart_delay(4), None);
        assert_eq!(restart_delay(255), None);
    }

    #[test]
    fn crashed_start_gate_respects_backoff_and_limit() {
        let now = Instant::now();
        assert_eq!(
            crashed_start_block(4, None, now),
            Some(CrashedStartBlock::Limit)
        );
        assert_eq!(
            crashed_start_block(255, None, now),
            Some(CrashedStartBlock::Limit)
        );
        assert_eq!(
            crashed_start_block(3, Some(now + Duration::from_secs(10)), now),
            Some(CrashedStartBlock::Backoff)
        );
        assert_eq!(crashed_start_block(3, Some(now), now), None);
        assert_eq!(crashed_start_block(0, None, now), None);
    }

    #[test]
    fn watchdog_completes_responses_and_closes_cleanly() {
        let watchdog = RpcWatchdog::default();
        watchdog.track(7, "block/open", Duration::from_millis(1));
        watchdog.complete(7);
        assert!(
            watchdog
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entries
                .is_empty()
        );

        watchdog.track(8, "block/action", Duration::ZERO);
        let expired = watchdog.wait_expired().expect("prazo vencido");
        assert_eq!(expired.method, "block/action");
        assert_eq!(expired.timeout_ms, 0);

        watchdog.close();
        assert!(watchdog.wait_expired().is_none());
        watchdog.track(9, "ignorado", Duration::ZERO);
        assert!(
            watchdog
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entries
                .is_empty()
        );
    }
}
