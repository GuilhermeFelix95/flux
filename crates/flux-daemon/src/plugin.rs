//! Host de plugins LPP v1: descoberta via `plugin.toml`, subprocessos NDJSON sobre `stdio`,
//! isolamento de crash, `plugin_kv` e blocos declarativos `ui` / `tui`.

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{
    CreateTerminal, PluginBlockInstance, PluginBlockSpec, PluginCommandSpec, PluginInfo,
    PluginSlotInfo, PluginSlotSpec, PluginState, PluginTheme, SlotKind,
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
        .with_context(|| format!("cor inválida: {text} (use #RRGGBB)"))?;
    Ok(u32::from_str_radix(hex, 16)?)
}

/// Lê um tema de dentro da pasta do plugin.
fn load_theme(dir: &Path, spec: &ThemeSpec) -> Result<PluginTheme> {
    let root_canon = dir.canonicalize()?;
    let file = dir.join(&spec.path).canonicalize()?;
    ensure!(
        file.starts_with(&root_canon),
        "o arquivo sai da pasta do plugin"
    );
    let meta = fs::metadata(&file)?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_THEME_BYTES,
        "o tema deve ser um arquivo de até 64 KiB"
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
    let background_image = match theme.background_image {
        Some(rel) => {
            let img = dir.join(&rel).canonicalize()?;
            ensure!(
                img.starts_with(&root_canon),
                "a imagem de fundo sai da pasta do plugin"
            );
            let ext = img
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            ensure!(
                BG_IMAGE_EXTS.contains(&ext.as_str()),
                "formato de imagem não suportado (use png, jpg, jpeg ou webp)"
            );
            let imeta = fs::metadata(&img)?;
            ensure!(
                imeta.is_file() && imeta.len() <= MAX_BG_IMAGE_BYTES,
                "a imagem de fundo deve ter até 8 MiB"
            );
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
    })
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

struct RunningProc {
    tx: mpsc::UnboundedSender<String>,
    child: Arc<Mutex<Child>>,
    stopping: Arc<Mutex<bool>>,
}

struct Entry {
    manifest: Manifest,
    dir: PathBuf,
    state: PluginState,
    error: Option<String>,
    proc: Option<RunningProc>,
    gen_seq: u64,
    crashes: u8,
    started_at: Option<Instant>,
    themes: Vec<PluginTheme>,
    theme_error: Option<String>,
}

impl Entry {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            id: self.manifest.id.clone(),
            name: self.manifest.name.clone(),
            version: self.manifest.version.clone(),
            description: self.manifest.description.clone(),
            dir: self.dir.to_string_lossy().into_owned(),
            state: self.state,
            error: self.error.clone().or_else(|| self.theme_error.clone()),
            commands: self.manifest.contributes.commands.clone(),
            blocks: self.manifest.contributes.blocks.clone(),
            themes: self.themes.clone(),
            slots: self.manifest.contributes.slots.clone(),
        }
    }
}

pub struct PluginHost {
    plugins: Mutex<BTreeMap<String, Entry>>,
    blocks: Mutex<BTreeMap<String, PluginBlockInstance>>,
    /// Última árvore `UiNode` enviada por slot (para dedup e limpeza ao desativar).
    slot_roots: Mutex<BTreeMap<SlotKind, (String, Value)>>,
    /// Último snapshot de estado enviado para cada `(plugin_id, slot)` (evita spam).
    last_slot_sent: Mutex<BTreeMap<(String, String), Value>>,
    next_id: AtomicU64,
    events: broadcast::Sender<Value>,
}

impl Default for PluginHost {
    fn default() -> Self {
        let (events, _) = broadcast::channel(128);
        Self {
            plugins: Mutex::default(),
            blocks: Mutex::default(),
            slot_roots: Mutex::default(),
            last_slot_sent: Mutex::default(),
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
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    fn emit(&self, kind: &str, data: Value) {
        let _ = self.events.send(json!({
            "jsonrpc": "2.0",
            "method": "plugin.event",
            "params": {
                "kind": kind,
                "data": data,
            }
        }));
    }

    fn search_roots(daemon: &Daemon) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(cfg_dir) = daemon.paths.config.parent() {
            roots.push(cfg_dir.join("plugins"));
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
        // Plugins do próprio repositório, só em build de desenvolvimento. Nunca a partir
        // do diretório atual: isso executaria código de qualquer repositório aberto.
        #[cfg(debug_assertions)]
        roots.push(PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../plugins"
        )));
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
                let Ok(manifest) = toml::from_str::<Manifest>(&raw) else {
                    continue;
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
        let mut map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|id, entry| found_ids.contains(id.as_str()) || entry.proc.is_some());
        for (id, manifest, dir, disabled) in found {
            let (themes, theme_error) = load_themes(&dir, &manifest.contributes.themes);
            if let Some(existing) = map.get_mut(&id) {
                existing.themes = themes;
                existing.theme_error = theme_error;
                existing.manifest = manifest;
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
                        state,
                        error: None,
                        proc: None,
                        gen_seq: 0,
                        crashes: 0,
                        started_at: None,
                        themes,
                        theme_error,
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
        self.plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(Entry::info)
            .collect()
    }

    pub fn blocks(&self) -> Vec<PluginBlockInstance> {
        self.blocks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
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
                e.proc.take()
            })
        };
        if let Some(proc) = proc {
            *proc.stopping.lock().unwrap_or_else(|e| e.into_inner()) = true;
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

    fn ensure_running(
        &self,
        daemon: &Arc<Daemon>,
        id: &str,
    ) -> Result<mpsc::UnboundedSender<String>> {
        // O lock vai até o registro: impede dois processos do mesmo plugin.
        let mut map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map
            .get_mut(id)
            .with_context(|| format!("plugin não encontrado: {id}"))?;
        ensure!(
            entry.state != PluginState::Disabled,
            "plugin {id} está desativado"
        );
        if let Some(proc) = &entry.proc {
            return Ok(proc.tx.clone());
        }

        let logs = daemon
            .paths
            .scrollback
            .parent()
            .context("diretório de estado")?
            .join("logs");
        fs::create_dir_all(&logs)?;
        let log_path = logs.join(format!("plugin-{id}.log"));
        let log =
            fs::File::create(&log_path).with_context(|| format!("criar {}", log_path.display()))?;
        let data_dir = daemon
            .paths
            .worktrees
            .parent()
            .context("diretório de dados")?
            .join("plugins-data")
            .join(id);
        fs::create_dir_all(&data_dir)?;

        let program = entry
            .manifest
            .command
            .first()
            .context("comando vazio no plugin.toml")?;
        let mut child = Command::new(program)
            .args(&entry.manifest.command[1..])
            .current_dir(&entry.dir)
            .env("FLUX_SOCKET", daemon.socket())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .with_context(|| format!("iniciar plugin {id} ({program})"))?;
        let mut stdin = child.stdin.take().context("stdin do plugin")?;
        let stdout = child.stdout.take().context("stdout do plugin")?;

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let child = Arc::new(Mutex::new(child));
        let stopping = Arc::new(Mutex::new(false));
        entry.gen_seq += 1;
        let gen_id = entry.gen_seq;
        entry.state = PluginState::Running;
        entry.error = None;
        entry.started_at = Some(Instant::now());
        entry.proc = Some(RunningProc {
            tx: tx.clone(),
            child: Arc::clone(&child),
            stopping: Arc::clone(&stopping),
        });
        let _ = tx.send(
            json!({
                "jsonrpc": "2.0",
                "id": self.next_id.fetch_add(1, Ordering::Relaxed),
                "method": "lpp/initialize",
                "params": {
                    "flux_version": env!("CARGO_PKG_VERSION"),
                    "lpp_version": "1.0",
                    "plugin_dir": entry.dir,
                    "data_dir": data_dir,
                }
            })
            .to_string(),
        );
        drop(map);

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

        // Thread leitora do stdout (NDJSON: plugin -> daemon).
        let daemon_clone = Arc::clone(daemon);
        let plugin_id = id.to_owned();
        let tx_reply = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(msg) = serde_json::from_str::<Value>(line.trim()) {
                    daemon_clone.plugins.handle_plugin_message(
                        &daemon_clone,
                        &plugin_id,
                        msg,
                        &tx_reply,
                    );
                }
            }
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
            let mut map = daemon_clone
                .plugins
                .plugins
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = map.get_mut(&plugin_id)
                && entry.gen_seq == gen_id
            {
                entry.proc = None;
                entry.state = PluginState::Crashed;
                entry.error = Some(match (last_line, status) {
                    (Some(line), _) => line,
                    (None, Some(code)) => format!("plugin encerrou com código {code}"),
                    (None, None) => "plugin encerrado inesperadamente".into(),
                });
                if entry
                    .started_at
                    .is_some_and(|t| t.elapsed() >= Duration::from_secs(30))
                {
                    entry.crashes = 0;
                }
                entry.crashes = entry.crashes.saturating_add(1);
                let attempt = entry.crashes;
                let info = entry.info();
                drop(map);
                daemon_clone
                    .plugins
                    .emit("state", serde_json::to_value(info).unwrap_or_default());

                // Auto-restart com backoff (1.5s, 3s, 6s) até 3 tentativas se houver blocos abertos.
                if attempt <= 3 {
                    let has_blocks = daemon_clone
                        .plugins
                        .blocks
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .values()
                        .any(|b| b.plugin_id == plugin_id && b.kind == "ui");
                    if has_blocks {
                        let delay_ms = 1500u64 << (attempt - 1);
                        let d2 = Arc::clone(&daemon_clone);
                        let pid = plugin_id.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(delay_ms));
                            let still_crashed = d2
                                .plugins
                                .plugins
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get(&pid)
                                .is_some_and(|e| {
                                    e.gen_seq == gen_id && e.state == PluginState::Crashed
                                });
                            if !still_crashed {
                                return;
                            }
                            if let Ok(tx) = d2.plugins.ensure_running(&d2, &pid) {
                                d2.plugins.reopen_ui_blocks(&d2, &pid, &tx);
                            }
                        });
                    }
                }
            }
        });

        self.emit("state", json!({"plugin_id": id, "state": "running"}));
        Ok(tx)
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
                    Err(anyhow::anyhow!("ui/update excede o limite de 512 KiB"))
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
                        Err(anyhow::anyhow!("slot/update excede o limite de 512 KiB"))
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
                            Err(anyhow::anyhow!(
                                "plugin {plugin_id} não declara o slot {slot_str}"
                            ))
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
                    Err(anyhow::anyhow!("app/action não permitida: {action}"))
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
            "workspace/list" => daemon.workspace_call("workspace.list", json!({})),
            _ => Err(anyhow::anyhow!("método LPP não suportado: {method}")),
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

    fn reopen_ui_blocks(
        &self,
        daemon: &Daemon,
        plugin_id: &str,
        tx: &mpsc::UnboundedSender<String>,
    ) {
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
            let _ = tx.send(
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "method": "block/open",
                    "params": {
                        "block_instance_id": inst.id,
                        "block_id": inst.block_id,
                        "workspace": ws,
                    }
                })
                .to_string(),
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
        Ok(match method {
            "plugin.list" => serde_json::to_value(self.list(daemon))?,
            "plugin.blocks" => serde_json::to_value(self.blocks())?,
            "plugin.slots" => serde_json::to_value(self.slots())?,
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
                        if let Ok(tx) = self.ensure_running(daemon, plugin_id) {
                            self.last_slot_sent
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(cache_key, state.clone());
                            let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                            let _ = tx.send(
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "method": "slot/render",
                                    "params": {
                                        "slot": slot_str,
                                        "slot_id": slot_id,
                                        "state": state,
                                    }
                                })
                                .to_string(),
                            );
                        }
                    }
                }
                json!({})
            }
            "plugin.slot_action" => {
                let plugin_id = params["plugin_id"].as_str().context("faltou plugin_id")?;
                let slot = params["slot"].as_str().context("faltou slot")?;
                let action_id = params["action_id"].as_str().context("faltou action_id")?;
                let tx = self.ensure_running(daemon, plugin_id)?;
                let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "method": "slot/action",
                        "params": {
                            "slot": slot,
                            "action_id": action_id,
                            "payload": params.get("payload").cloned().unwrap_or(Value::Null),
                        }
                    })
                    .to_string(),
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
                    }
                    self.emit("state", json!({"plugin_id": id, "state": PluginState::Disabled}));
                }
                json!({"disabled": targets})
            }
            "plugin.reload" => {
                self.discover(daemon);
                self.emit("reloaded", json!({}));
                serde_json::to_value(self.list(daemon))?
            }
            "plugin.enable" | "plugin.disable" => {
                let id = params["plugin_id"].as_str().context("faltou plugin_id")?;
                ensure!(valid_id(id), "plugin_id inválido");
                let disable = method == "plugin.disable";
                kv_set(daemon, "flux", &format!("disabled:{id}"), &json!(disable))?;
                if !disable {
                    // Recarrega manifesto/temas do disco ao ativar para refletir edições sem reiniciar.
                    self.discover(daemon);
                } else {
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
                }
                self.emit("state", json!({"plugin_id": id, "state": state}));
                json!({})
            }
            "plugin.restart" => {
                let id = params["plugin_id"].as_str().context("faltou plugin_id")?;
                if let Some(entry) = self
                    .plugins
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(id)
                {
                    entry.crashes = 0;
                }
                self.stop_proc(id);
                let tx = self.ensure_running(daemon, id)?;
                self.reopen_ui_blocks(daemon, id, &tx);
                json!({})
            }
            "plugin.command_exec" => {
                let plugin_id = params["plugin_id"].as_str().context("faltou plugin_id")?;
                let command_id = params["command_id"].as_str().context("faltou command_id")?;
                let ws_id = params["workspace_id"].as_str();
                let tx = self.ensure_running(daemon, plugin_id)?;
                let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let ws = Self::workspace_payload(daemon, ws_id);
                let _ = tx.send(
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "method": "command/execute",
                        "params": {
                            "command_id": command_id,
                            "workspace": ws,
                            "args": params.get("args").cloned().unwrap_or(Value::Null),
                        }
                    })
                    .to_string(),
                );
                json!({})
            }
            "plugin.block_open" => {
                let plugin_id = params["plugin_id"].as_str().context("faltou plugin_id")?;
                let block_id = params["block_id"].as_str().context("faltou block_id")?;
                let ws_id = params["workspace_id"].as_str().map(str::to_owned);
                let (spec, cmd) = {
                    let map = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
                    let entry = map
                        .get(plugin_id)
                        .with_context(|| format!("plugin não encontrado: {plugin_id}"))?;
                    let spec = entry
                        .manifest
                        .contributes
                        .blocks
                        .iter()
                        .find(|b| b.id == block_id)
                        .cloned()
                        .with_context(|| {
                            format!("bloco {block_id} não encontrado em {plugin_id}")
                        })?;
                    ensure!(
                        entry.state != PluginState::Disabled,
                        "plugin {plugin_id} está desativado"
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
                let tx = self.ensure_running(daemon, plugin_id)?;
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
                let _ = tx.send(
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "method": "block/open",
                        "params": {
                            "block_instance_id": inst_id,
                            "block_id": block_id,
                            "workspace": ws,
                        }
                    })
                    .to_string(),
                );
                serde_json::to_value(inst)?
            }
            "plugin.block_action" => {
                let block_instance_id = params["block_instance_id"]
                    .as_str()
                    .context("faltou block_instance_id")?;
                let action_id = params["action_id"].as_str().context("faltou action_id")?;
                let plugin_id = self
                    .blocks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(block_instance_id)
                    .map(|b| b.plugin_id.clone())
                    .with_context(|| format!("bloco não encontrado: {block_instance_id}"))?;
                let tx = self.ensure_running(daemon, &plugin_id)?;
                let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "method": "block/action",
                        "params": {
                            "block_instance_id": block_instance_id,
                            "action_id": action_id,
                            "payload": params.get("payload").cloned().unwrap_or(Value::Null),
                        }
                    })
                    .to_string(),
                );
                json!({})
            }
            "plugin.block_close" => {
                let block_instance_id = params["block_instance_id"]
                    .as_str()
                    .context("faltou block_instance_id")?;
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
                        let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                        let _ = tx.send(
                            json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "method": "block/close",
                                "params": { "block_instance_id": block_instance_id }
                            })
                            .to_string(),
                        );
                    }
                }
                json!({})
            }
            _ => bail!("método plugin desconhecido: {method}"),
        })
    }
}
