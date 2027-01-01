//! Plugin oficial Navegador (agent-browser): baixado só quando o usuário pede.

use flux_protocol::{SavedLogin, tr, trf};
use std::{
    fs,
    io::Read,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, MutexGuard},
};

use flux_protocol::{BrowserData, BrowserImport};

use crate::browser_import;
use anyhow::{Context, Result, bail};
use flux_protocol::OfficialPlugin;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub const BROWSER_ID: &str = "browser";
fn sandbox_help() -> &'static str {
    tr!(
        "O Ubuntu bloqueou o sandbox do Chromium. Instale o perfil AppArmor do Flux (packaging/linux/flux-browser.apparmor) ou reinstale o pacote.",
        "Ubuntu blocked the Chromium sandbox. Install the Flux AppArmor profile (packaging/linux/flux-browser.apparmor) or reinstall the package."
    )
}
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Uma página vazia, servida uma vez em `127.0.0.1`.
fn blank_page() -> Result<String> {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/", listener.local_addr()?);
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    Ok(url)
}

const IDLE_TIMEOUT_MS: &str = "600000";
/// Conexões tentadas antes de aceitar uma velocidade baixa.
const FAST_ATTEMPTS: u32 = 5;

/// Motor que desenha as páginas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    /// Chrome headless shell: permite ver a tela ao vivo.
    Chrome,
    /// Mais leve, para uso em segundo plano.
    Obscura,
}

impl Engine {
    const ALL: [Self; 2] = [Self::Chrome, Self::Obscura];

    pub fn parse(id: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|e| e.id() == id)
            .context("motor desconhecido")
    }

    fn id(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Obscura => "obscura",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Obscura => "Obscura",
        }
    }

    /// Caminho do executável, relativo à pasta do plugin.
    fn executable(self) -> &'static str {
        match self {
            Self::Chrome => "chrome-headless-shell-linux64/chrome-headless-shell",
            Self::Obscura => "obscura",
        }
    }
}

/// O que baixar. A versão é fixada: só muda numa atualização do Flux.
#[derive(Clone)]
pub struct Release {
    pub version: &'static str,
    pub url: String,
    pub sha256: String,
    /// Zip do Chrome headless shell.
    pub chrome_url: String,
    pub chrome_sha256: String,
    /// Pacote `.tar.gz` do Obscura.
    pub obscura_url: String,
    pub obscura_sha256: String,
    /// Protocolo aceito pelo `curl` (`=https` fora dos testes).
    pub protocol: &'static str,
}

impl Release {
    fn current() -> Option<Self> {
        if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return None;
        }
        Some(Self {
            version: "0.45.1",
            url: "https://github.com/vercel-labs/agent-browser/releases/download/v0.45.1/agent-browser-linux-x64"
                .into(),
            sha256: "02a8212b11c45807eea77cee4dd3cd394f5b7574106d3b7f9d289fc23b934603".into(),
            chrome_url: "https://storage.googleapis.com/chrome-for-testing-public/159.0.8154.112/linux64/chrome-headless-shell-linux64.zip"
                .into(),
            chrome_sha256: "698e182d4e1144476a76e1453057a7cd8b4a5532270ff8813942df620b02a802".into(),
            obscura_url: "https://github.com/h4ckf0r0day/obscura/releases/download/v0.3.0/obscura-x86_64-linux.tar.gz"
                .into(),
            obscura_sha256: "ec768f4ebe0148c32985e62114397a86974691e9f0364d14b24057aab4df1bdd".into(),
            protocol: "=https",
        })
    }
}

#[derive(Default)]
struct Job {
    running: bool,
    cancelled: bool,
    stage: Option<String>,
    percent: Option<u8>,
    error: Option<String>,
    /// Grupo do processo em execução, para cancelar.
    group: Option<i32>,
}

type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct Browser {
    dir: PathBuf,
    sockets: PathBuf,
    release: Option<Release>,
    job: Arc<Mutex<Job>>,
    notify: Notify,
}

impl Browser {
    pub fn new(dir: PathBuf, runtime: &Path, notify: Notify) -> Self {
        Self::with_release(dir, runtime.join("ab"), Release::current(), notify)
    }

    pub fn with_release(
        dir: PathBuf,
        sockets: PathBuf,
        release: Option<Release>,
        notify: Notify,
    ) -> Self {
        Self {
            dir,
            sockets,
            release,
            job: Arc::default(),
            notify,
        }
    }

    fn job(&self) -> MutexGuard<'_, Job> {
        self.job.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn binary(&self) -> PathBuf {
        self.dir.join("agent-browser")
    }

    fn has(&self, engine: Engine) -> bool {
        self.dir.join(engine.executable()).exists()
    }

    fn engines(&self) -> Vec<Engine> {
        Engine::ALL.into_iter().filter(|e| self.has(*e)).collect()
    }

    /// Motor escolhido, entre os que estão instalados.
    fn selected(&self) -> Engine {
        let installed = self.engines();
        fs::read_to_string(self.dir.join("engine"))
            .ok()
            .and_then(|id| Engine::parse(&id).ok())
            .filter(|e| installed.contains(e))
            .or_else(|| installed.first().copied())
            .unwrap_or(Engine::Obscura)
    }

    fn installed_version(&self) -> Option<String> {
        fs::read_to_string(self.dir.join("installed"))
            .ok()
            .filter(|_| self.binary().exists() && !self.engines().is_empty())
    }

    fn migrate_enabled(&self) -> Result<()> {
        let legacy = self.dir.join("enabled");
        if legacy.exists() {
            fs::rename(legacy, self.flag(self.selected()))?;
        }
        Ok(())
    }

    fn flag(&self, engine: Engine) -> PathBuf {
        self.dir.join(format!("enabled-{}", engine.id()))
    }

    pub fn status(&self) -> OfficialPlugin {
        let installed = self.installed_version();
        let selected = self.selected();
        let legacy = self.dir.join("enabled").exists();
        let enabled_engines: Vec<String> = self
            .engines()
            .into_iter()
            .filter(|&e| {
                installed.is_some() && (self.flag(e).exists() || (legacy && selected == e))
            })
            .map(|e| e.id().into())
            .collect();
        let job = self.job();
        OfficialPlugin {
            id: BROWSER_ID.into(),
            name: tr!("Navegador", "Browser").into(),
            description: tr!(
                "Veja páginas HTML e sites dentro do Flux.",
                "View HTML pages and websites inside Flux."
            )
            .into(),
            version: installed
                .clone()
                .or_else(|| self.release.as_ref().map(|r| r.version.into()))
                .unwrap_or_default(),
            supported: self.release.is_some(),
            installed: installed.is_some(),
            enabled: !enabled_engines.is_empty(),
            enabled_engines,
            engine: selected.id().into(),
            engines: self.engines().iter().map(|e| e.id().into()).collect(),
            stage: job.stage.clone(),
            percent: job.percent,
            error: job.error.clone(),
        }
    }

    /// Baixa em uma thread; o andamento chega por `notify`.
    pub fn install(&self, engine: Engine) -> Result<()> {
        if self.installed_version().is_some() && self.has(engine) {
            return self.set_engine(engine);
        }
        let release = self.release.clone().context(tr!(
            "o Navegador ainda não tem pacote para este sistema",
            "the Browser has no package for this system yet"
        ))?;
        {
            let mut job = self.job();
            if job.running {
                return Ok(());
            }
            *job = Job {
                running: true,
                ..Job::default()
            };
        }
        let this = self.clone();
        std::thread::spawn(move || {
            // Acrescentar um motor não pode apagar o que já funciona.
            let added = this.installed_version().is_some();
            let result = this.run_install(&release, engine, added);
            let cancelled = this.job().cancelled;
            if result.is_err() || cancelled {
                if added {
                    this.discard(engine);
                } else {
                    let _ = fs::remove_dir_all(&this.dir);
                }
            }
            *this.job() = Job {
                error: result
                    .err()
                    .filter(|_| !cancelled)
                    .map(|e| format!("{e:#}")),
                ..Job::default()
            };
            (this.notify)();
        });
        Ok(())
    }

    fn run_install(&self, release: &Release, engine: Engine, added: bool) -> Result<()> {
        if !added {
            // Sobras de uma instalação interrompida.
            if self.dir.exists() {
                fs::remove_dir_all(&self.dir)?;
            }
            fs::create_dir_all(&self.dir)?;
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
            self.progress("Baixando agent-browser…");
            self.download(release, &release.url, &release.sha256, &self.binary())?;
            fs::set_permissions(self.binary(), fs::Permissions::from_mode(0o700))?;
        }
        self.discard(engine);
        let label = engine.label();
        let (url, sha256, name) = match engine {
            Engine::Chrome => (&release.chrome_url, &release.chrome_sha256, "chrome.zip"),
            Engine::Obscura => (
                &release.obscura_url,
                &release.obscura_sha256,
                "obscura.tar.gz",
            ),
        };
        self.progress(&format!("Baixando {label}…"));
        let package = self.dir.join(name);
        self.download(release, url, sha256, &package)?;

        self.progress(&format!("Extraindo {label}…"));
        // Extrai à parte e move no fim: executável presente significa completo.
        let staging = self.dir.join("staging");
        fs::create_dir_all(&staging)?;
        let unpack = match engine {
            Engine::Chrome => {
                let mut unzip = Command::new("unzip");
                unzip
                    .args(["-q", "-o"])
                    .arg(&package)
                    .arg("-d")
                    .arg(&staging);
                unzip
            }
            // Só o navegador: o `obscura-worker` do pacote serve à raspagem em lote.
            Engine::Obscura => {
                let mut tar = Command::new("tar");
                tar.arg("-xzf")
                    .arg(&package)
                    .arg("-C")
                    .arg(&staging)
                    .arg("obscura");
                tar
            }
        };
        self.run(unpack, &format!("extrair o {label}"))?;
        let top = engine.executable().split('/').next().unwrap_or_default();
        fs::rename(staging.join(top), self.dir.join(top))?;
        fs::remove_dir_all(&staging)?;
        fs::remove_file(&package)?;
        if !added {
            fs::write(self.dir.join("engine"), engine.id())?;
        }
        fs::write(self.dir.join("installed"), release.version)?;
        Ok(())
    }

    /// Apaga o que houver de um motor, completo ou pela metade.
    fn discard(&self, engine: Engine) {
        let leftovers: &[&str] = match engine {
            Engine::Chrome => &[
                "staging",
                "chrome-headless-shell-linux64",
                "chrome.zip",
                "chrome.partial",
            ],
            Engine::Obscura => &[
                "staging",
                "obscura",
                "obscura.tar.gz",
                "obscura.tar.partial",
            ],
        };
        for name in leftovers {
            let path = self.dir.join(name);
            let _ = fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path));
        }
    }

    /// Troca o padrão sem interromper as sessões.
    pub fn set_engine(&self, engine: Engine) -> Result<()> {
        if !self.has(engine) {
            bail!(trf!(
                "o motor {} não está instalado",
                "the {} engine is not installed",
                engine.label()
            ));
        }
        if self.selected() != engine {
            self.migrate_enabled()?;
            fs::write(self.dir.join("engine"), engine.id())?;
        }
        (self.notify)();
        Ok(())
    }

    /// Baixa com `curl` e só entrega o arquivo se o SHA-256 conferir.
    fn download(&self, release: &Release, url: &str, sha256: &str, to: &Path) -> Result<()> {
        let partial = to.with_extension("partial");
        // Algumas conexões saem muito lentas: troca de conexão e retoma do ponto.
        for attempt in 0..=FAST_ATTEMPTS {
            let (limit, seconds) = if attempt < FAST_ATTEMPTS {
                ("200000", "15")
            } else {
                ("1000", "60")
            };
            let mut curl = Command::new("curl");
            curl.args(["--proto", release.protocol, "-fL", "--progress-bar"])
                .args(["--speed-limit", limit, "--speed-time", seconds])
                .args(["-C", "-", "-o"])
                .arg(&partial)
                .arg(url);
            match self.run(curl, tr!("baixar os arquivos", "download the files")) {
                Ok(()) => break,
                Err(error) if attempt == FAST_ATTEMPTS || self.job().cancelled => {
                    return Err(error);
                }
                Err(_) => {}
            }
        }
        if sha256_of(&partial)? != sha256 {
            bail!(tr!(
                "A verificação do arquivo falhou (SHA-256 diferente). Nada foi instalado.",
                "File verification failed (different SHA-256). Nothing was installed."
            ));
        }
        fs::rename(&partial, to)?;
        Ok(())
    }

    /// Executa em grupo próprio, lendo o percentual impresso na saída.
    fn run(&self, mut command: Command, what: &str) -> Result<()> {
        if self.job().cancelled {
            bail!("cancelado");
        }
        let (mut reader, writer) = std::io::pipe()?;
        command
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .process_group(0);
        let mut child: Child = command.spawn().context(what.to_owned())?;
        // Solta as pontas de escrita para a leitura terminar com o processo.
        drop(command);
        self.job().group = i32::try_from(child.id()).ok();

        let mut tail = String::new();
        let mut chunk = [0u8; 512];
        while let Ok(n @ 1..) = reader.read(&mut chunk) {
            tail.push_str(&String::from_utf8_lossy(&chunk[..n]));
            if let Some(percent) = last_percent(&tail) {
                let changed = self.job().percent != Some(percent);
                if changed {
                    self.job().percent = Some(percent);
                    (self.notify)();
                }
            }
            let keep = tail.chars().rev().take(300).collect::<Vec<_>>();
            tail = keep.into_iter().rev().collect();
        }
        let status = child.wait()?;
        self.job().group = None;
        if !status.success() {
            bail!(trf!(
                "Não foi possível {what}: {}",
                "Could not {what}: {}",
                tail.trim()
            ));
        }
        Ok(())
    }

    /// `agent-browser` isolado: perfil e sockets próprios, sem os dados do usuário.
    fn command(&self, engine: Engine, args: &[&str]) -> Result<Command> {
        self.session_command(engine, false, args)
    }

    fn session_command(&self, engine: Engine, guest: bool, args: &[&str]) -> Result<Command> {
        let sockets = self.sockets.join(engine.id());
        fs::create_dir_all(&sockets)?;
        fs::set_permissions(&sockets, fs::Permissions::from_mode(0o700))?;
        let mut command = Command::new(self.binary());
        command
            .args(args)
            .current_dir(&self.dir)
            .envs(self.env(engine, guest));
        Ok(command)
    }

    /// Sessão do usuário (logins salvos) ou visitante, sem nada guardado.
    fn socket_dir(&self, engine: Engine, guest: bool) -> PathBuf {
        if guest {
            self.sockets.join("guest").join(engine.id())
        } else {
            self.sockets.join(engine.id())
        }
    }

    fn env(&self, engine: Engine, guest: bool) -> Vec<(&'static str, String)> {
        let path = |p: PathBuf| p.to_string_lossy().into_owned();
        let mut env = vec![
            ("HOME", path(self.dir.clone())),
            (
                "AGENT_BROWSER_SOCKET_DIR",
                path(self.socket_dir(engine, guest)),
            ),
            ("AGENT_BROWSER_ENGINE", engine.id().into()),
            (
                "AGENT_BROWSER_EXECUTABLE_PATH",
                path(self.dir.join(engine.executable())),
            ),
            ("AGENT_BROWSER_IDLE_TIMEOUT_MS", IDLE_TIMEOUT_MS.into()),
        ];
        // Guarda cookies e armazenamento local entre usos.
        if matches!(engine, Engine::Chrome) && !guest {
            env.push(("AGENT_BROWSER_RESTORE", "flux".into()));
        }
        env
    }

    /// Onde o agent-browser anota a porta do transmissor da tela.
    pub fn stream_file(&self, guest: bool) -> PathBuf {
        self.socket_dir(Engine::Chrome, guest)
            .join("default.stream")
    }

    /// O painel ao vivo só existe com o Chrome.
    pub fn live(&self) -> bool {
        let status = self.status();
        status.active("chrome")
    }

    /// Navegação pedida pela barra do painel.
    pub fn navigate(&self, action: &str, url: &str, guest: bool) -> Result<()> {
        if !self.live() {
            bail!(tr!(
                "o painel precisa do Navegador ativo com o Chrome",
                "the panel needs the Browser active with Chrome"
            ));
        }
        let args = match action {
            "open" => vec!["open".to_owned(), address(url)?],
            "back" | "forward" | "reload" => vec![action.to_owned()],
            // Preenche e envia na página aberta; o motor recusa se o site for outro.
            "login" if !guest && self.logins().iter().any(|login| login.name == url) => {
                ["auth", "login", url, "--no-navigate"]
                    .map(str::to_owned)
                    .to_vec()
            }
            _ => bail!(tr!("ação desconhecida", "unknown action")),
        };
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = self
            .session_command(Engine::Chrome, guest, &args)?
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            if error.contains("No usable sandbox") {
                bail!(sandbox_help());
            }
            bail!("{}", error.trim());
        }
        Ok(())
    }

    /// A página passa a ter o tamanho do painel, sem faixas em volta.
    pub fn viewport(&self, width: u64, height: u64) -> Result<()> {
        if !self.live() {
            return Ok(());
        }
        let size = [width.clamp(320, 3840), height.clamp(240, 2160)].map(|n| n.to_string());
        let output = self
            .command(Engine::Chrome, &["set", "viewport", &size[0], &size[1]])?
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
        }
        Ok(())
    }

    /// Como rodar o navegador de fora do daemon (`flux browser`); só com o plugin ativo.
    pub fn invocation(&self, requested: Option<&str>, guest: bool) -> Result<Value> {
        let status = self.status();
        let id = requested
            .or_else(|| status.default_engine())
            .unwrap_or(&status.engine);
        let engine = Engine::parse(id)?;
        if !status.active(id) {
            bail!(trf!(
                "{} desativado: ative em Configurações → Plugins → Navegador",
                "{} disabled: enable it in Settings → Plugins → Browser",
                engine.label()
            ));
        }
        self.command(engine, &[])?;
        let env: Map<String, Value> = self
            .env(engine, guest)
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.into()))
            .collect();
        Ok(json!({"binary": self.binary(), "env": env}))
    }

    fn progress(&self, stage: &str) {
        {
            let mut job = self.job();
            job.stage = Some(stage.into());
            job.percent = None;
        }
        (self.notify)();
    }

    pub fn cancel(&self) {
        let group = {
            let mut job = self.job();
            job.cancelled = job.running;
            job.group
        };
        if let Some(group) = group {
            // SAFETY: sinal para o grupo criado em `run`.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }

    /// Encerra navegadores abertos pelo plugin.
    // O daemon serializa comandos. Um "wait" longo pode bloquear até o "close".
    #[cfg(target_os = "linux")]
    fn interrupt_busy_session(&self, engine: Engine, guest: bool, pid_file: &Path) -> Result<()> {
        let pid: i32 = fs::read_to_string(pid_file)?.trim().parse()?;
        let proc = PathBuf::from(format!("/proc/{pid}"));
        let expected = format!(
            "AGENT_BROWSER_SOCKET_DIR={}",
            self.socket_dir(engine, guest).display()
        );
        if pid <= 1
            || fs::read_link(proc.join("exe"))? != self.binary().canonicalize()?
            || !fs::read(proc.join("environ"))?
                .split(|&c| c == 0)
                .any(|v| v == expected.as_bytes())
            || unsafe { libc::getsid(pid) } != pid
        {
            bail!(trf!(
                "Não foi possível identificar a sessão de {}",
                "Could not identify the {} session",
                engine.label()
            ));
        }
        // O navegador tem grupo próprio dentro da sessão desse daemon.
        let executable = self.dir.join(engine.executable()).canonicalize()?;
        for task in fs::read_dir(proc.join("task"))?.flatten() {
            let children = fs::read_to_string(task.path().join("children")).unwrap_or_default();
            for child in children
                .split_whitespace()
                .filter_map(|id| id.parse::<i32>().ok())
            {
                if child > 1
                    && unsafe { libc::getsid(child) == pid && libc::getpgid(child) == child }
                    && fs::read_link(format!("/proc/{child}/exe")).as_ref().ok()
                        == Some(&executable)
                {
                    // SAFETY: grupo próprio do motor verificado acima.
                    unsafe { libc::killpg(child, libc::SIGKILL) };
                }
            }
        }
        // SAFETY: daemon da sessão isolada verificado acima. SIGTERM também aguarda a fila.
        if unsafe { libc::kill(pid, libc::SIGKILL) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        for _ in 0..50 {
            if !proc.exists() {
                for ext in ["pid", "stream", "sock", "port"] {
                    let _ = fs::remove_file(pid_file.with_extension(ext));
                }
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        bail!(trf!(
            "O processo de {} ainda está ativo",
            "The {} process is still running",
            engine.label()
        ))
    }

    fn close_engine(&self, engine: Engine) -> Result<()> {
        self.close_session(engine, false)
            .and(self.close_session(engine, true))
    }

    fn close_session(&self, engine: Engine, guest: bool) -> Result<()> {
        let sockets = self.socket_dir(engine, guest);
        if !sockets.exists() {
            return Ok(());
        }
        let mut close = self
            .session_command(engine, guest, &["close", "--all"])?
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let started = std::time::Instant::now();
        let pid_file = sockets.join("default.pid");

        loop {
            if let Some(status) = close.try_wait()? {
                if !pid_file.exists() && status.success() {
                    return Ok(());
                }
                if !status.success() {
                    bail!(
                        "{}",
                        trf!(
                            "Falha ao encerrar {} ({status})",
                            "Failed to close {} ({status})",
                            engine.label()
                        )
                    );
                }
            }
            #[cfg(target_os = "linux")]
            if started.elapsed().as_millis() >= 350 && pid_file.exists() {
                let _ = close.kill();
                let _ = close.wait();
                return self.interrupt_busy_session(engine, guest, &pid_file);
            }
            if started.elapsed().as_secs() >= 3 {
                let _ = close.kill();
                let _ = close.wait();
                bail!(
                    "{}",
                    trf!(
                        "Tempo esgotado ao encerrar {}",
                        "Timed out closing {}",
                        engine.label()
                    )
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }

    pub fn close_sessions(&self) -> Result<()> {
        let mut result = Ok(());
        for engine in self.engines() {
            result = result.and(self.close_engine(engine));
        }
        result
    }

    fn bookmarks_file(&self) -> PathBuf {
        self.dir.join("bookmarks.json")
    }

    fn logins_file(&self) -> PathBuf {
        self.dir.join("logins.json")
    }

    fn logins(&self) -> Vec<SavedLogin> {
        fs::read(self.logins_file())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// As senhas vão para o cofre cifrado do agent-browser; a lista guarda só site e usuário.
    fn save_passwords(&self, passwords: &[browser_import::Password]) -> Result<usize> {
        use sha2::{Digest, Sha256};
        use std::io::Write;
        let mut logins = self.logins();
        let mut saved = 0;
        for item in passwords {
            let digest = Sha256::digest(format!("{}\n{}", item.url, item.username));
            let name: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
            let name = format!("login-{name}");
            // A senha entra pela entrada padrão: não aparece na lista de processos.
            let args = [
                "auth",
                "save",
                &name,
                "--url",
                &item.url,
                "--username",
                &item.username,
                "--password-stdin",
            ];
            let mut child = self
                .command(Engine::Chrome, &args)?
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let wrote = child
                .stdin
                .take()
                .is_some_and(|mut stdin| stdin.write_all(item.password.as_bytes()).is_ok());
            if !(child.wait()?.success() && wrote) {
                continue;
            }
            saved += 1;
            logins.retain(|login| login.name != name);
            logins.push(SavedLogin {
                name,
                url: item.url.clone(),
                username: item.username.clone(),
            });
        }
        fs::write(self.logins_file(), serde_json::to_vec(&logins)?)?;
        Ok(saved)
    }

    pub fn data(&self) -> BrowserData {
        BrowserData {
            sources: home()
                .map(|home| browser_import::sources(&home))
                .unwrap_or_default(),
            bookmarks: fs::read(self.bookmarks_file())
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default(),
            logins: self.logins(),
        }
    }

    /// Cookies entram na sessão salva; favoritos, numa lista do painel.
    pub fn import(&self, source: &str) -> Result<BrowserImport> {
        if !self.live() {
            bail!(tr!(
                "instale e ative o Chromium antes de importar",
                "install and enable Chromium before importing"
            ));
        }
        let home = home().context(tr!("sem pasta pessoal", "no home folder"))?;
        let tmp = self.sockets.clone();
        fs::create_dir_all(&tmp)?;
        let data = browser_import::read(&home, source, &tmp)?;
        let mut result = BrowserImport {
            skipped: data.unreadable,
            bookmarks: data.bookmarks.len(),
            ..BrowserImport::default()
        };
        result.passwords = self.save_passwords(&data.passwords)?;
        result.skipped += data.passwords.len() - result.passwords;
        if !data.cookies.is_empty() {
            // Cookies só entram com uma página `http` aberta; a falha ao abrir já diz o motivo.
            let page = blank_page()?;
            self.agent(&["open", &page])?;
            let file = tmp.join(format!("cookies-{}.json", std::process::id()));
            let outcome = self.set_cookies(&file, &data.cookies);
            let _ = fs::remove_file(&file);
            let set = outcome?;
            result.cookies = set;
            result.skipped += data.cookies.len() - set;
            // Encerrar é o que grava a sessão em disco.
            self.close_session(Engine::Chrome, false)?;
        }
        fs::write(self.bookmarks_file(), serde_json::to_vec(&data.bookmarks)?)?;
        (self.notify)();
        Ok(result)
    }

    /// Um cookie inválido derruba o lote: os lotes recusados vão um a um.
    fn set_cookies(&self, file: &Path, cookies: &[Value]) -> Result<usize> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let write = |batch: &[Value]| -> Result<bool> {
            let _ = fs::remove_file(file);
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(file)?
                .write_all(&serde_json::to_vec(batch)?)?;
            let path = file.to_string_lossy().into_owned();
            Ok(self.agent(&["cookies", "set", "--curl", &path]).is_ok())
        };
        let mut set = 0;
        for batch in cookies.chunks(100) {
            if write(batch)? {
                set += batch.len();
                continue;
            }
            for cookie in batch {
                set += usize::from(write(std::slice::from_ref(cookie))?);
            }
        }
        Ok(set)
    }

    fn agent(&self, args: &[&str]) -> Result<()> {
        let output = self
            .command(Engine::Chrome, args)?
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            let error = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            if error.contains("No usable sandbox") {
                bail!(sandbox_help());
            }
            bail!("{}", error.trim());
        }
        Ok(())
    }

    /// Apaga logins, armazenamento local e favoritos importados.
    pub fn clear_logins(&self) -> Result<()> {
        self.close_engine(Engine::Chrome)?;
        let sessions = self.dir.join(".agent-browser/sessions");
        if sessions.exists() {
            fs::remove_dir_all(sessions)?;
        }
        let auth = self.dir.join(".agent-browser/auth");
        if auth.exists() {
            fs::remove_dir_all(auth)?;
        }
        for file in [self.bookmarks_file(), self.logins_file()] {
            if file.exists() {
                fs::remove_file(file)?;
            }
        }
        (self.notify)();
        Ok(())
    }

    pub fn set_enabled(&self, engine: Engine, enabled: bool) -> Result<()> {
        if !self.has(engine) || self.installed_version().is_none() {
            bail!(tr!("motor não instalado", "engine not installed"));
        }
        self.migrate_enabled()?;
        let flag = self.flag(engine);
        if enabled {
            fs::write(flag, "")?;
        } else if flag.exists() {
            fs::remove_file(&flag)?;
            if let Err(error) = self.close_engine(engine) {
                fs::write(flag, "")?;
                return Err(error);
            }
        }
        (self.notify)();
        Ok(())
    }

    pub fn remove(&self) -> Result<()> {
        if self.job().running {
            bail!(tr!(
                "cancele o download antes de remover",
                "cancel the download before removing"
            ));
        }
        self.close_sessions()?;
        if self.dir.exists() {
            fs::remove_dir_all(&self.dir)?;
        }
        (self.notify)();
        Ok(())
    }
}

pub(crate) fn sha256_of(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        match file.read(&mut chunk)? {
            0 => break,
            n => hash.update(&chunk[..n]),
        }
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Último percentual impresso (`45.3%`), sem a parte decimal.
pub(crate) fn last_percent(output: &str) -> Option<u8> {
    let head = &output[..output.rfind('%')?];
    let start = head
        .rfind(|c: char| !c.is_ascii_digit() && c != '.')
        .map_or(0, |i| i + 1);
    let value: f32 = head[start..].parse().ok()?;
    (0.0..=100.0).contains(&value).then_some(value as u8)
}

/// Completa o que foi digitado na barra; só `http`, `https` e `file`.
fn address(typed: &str) -> Result<String> {
    let typed = typed.trim();
    if typed.is_empty() || typed.starts_with('-') {
        bail!(tr!("endereço inválido", "invalid address"));
    }
    Ok(match typed.split_once("://") {
        Some(("http" | "https" | "file", _)) => typed.to_owned(),
        Some(_) => bail!(tr!("endereço não suportado", "unsupported address")),
        None if typed.starts_with('/') => format!("file://{typed}"),
        None if typed.starts_with("localhost") || typed.starts_with("127.0.0.1") => {
            format!("http://{typed}")
        }
        None => format!("https://{typed}"),
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Faz o papel do agent-browser: registra o ambiente ao ser fechado.
    const FAKE: &str = "#!/bin/sh\n\
        echo \"$HOME|$AGENT_BROWSER_ENGINE|$AGENT_BROWSER_EXECUTABLE_PATH|$@\" > env\n";

    fn browser(tmp: &Path, sha256: Option<&str>) -> Browser {
        let asset = tmp.join("asset");
        fs::write(&asset, FAKE).unwrap();
        fs::write(tmp.join("obscura"), "x").unwrap();
        let package = tmp.join("engine.tar.gz");
        let made = Command::new("tar")
            .arg("-czf")
            .arg(&package)
            .arg("-C")
            .arg(tmp)
            .arg("obscura")
            .status()
            .unwrap();
        assert!(made.success());
        let zip = tmp.join("chrome.zip");
        let made = Command::new("python3")
            .args([
                "-c",
                "import sys,zipfile;zipfile.ZipFile(sys.argv[1],'w').writestr('chrome-headless-shell-linux64/chrome-headless-shell','x')",
            ])
            .arg(&zip)
            .status()
            .unwrap();
        assert!(made.success());
        let release = Release {
            version: "9.9.9",
            url: format!("file://{}", asset.display()),
            sha256: sha256.map_or_else(|| sha256_of(&asset).unwrap(), str::to_owned),
            chrome_url: format!("file://{}", zip.display()),
            chrome_sha256: sha256_of(&zip).unwrap(),
            obscura_url: format!("file://{}", package.display()),
            obscura_sha256: sha256_of(&package).unwrap(),
            protocol: "=file",
        };
        Browser::with_release(
            tmp.join("official"),
            tmp.join("ab"),
            Some(release),
            Arc::new(|| {}),
        )
    }

    fn wait(browser: &Browser) -> OfficialPlugin {
        for _ in 0..500 {
            if !browser.job().running {
                return browser.status();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("instalação não terminou: {:?}", browser.status());
    }

    #[test]
    fn installs_disabled_then_enables_disables_and_removes() {
        let tmp = tempfile::tempdir().unwrap();
        let browser = browser(tmp.path(), None);
        assert!(!browser.status().installed);

        browser.install(Engine::Obscura).unwrap();
        let status = wait(&browser);
        eprintln!("após instalar: {status:?}");
        assert!(status.installed && !status.enabled);
        assert_eq!(status.version, "9.9.9");
        let dir = tmp.path().join("official");
        let engine = dir.join("obscura");
        assert!(engine.exists() && !dir.join("obscura.tar.gz").exists());

        browser.set_enabled(Engine::Obscura, true).unwrap();
        assert!(browser.status().enabled);
        let run = browser.invocation(None, false).unwrap();
        assert_eq!(run["env"]["AGENT_BROWSER_ENGINE"], "obscura");
        browser.set_enabled(Engine::Obscura, false).unwrap();
        assert!(!browser.status().enabled);
        let refused = browser.invocation(None, false).unwrap_err().to_string();
        assert!(refused.contains("desativado"), "{refused}");
        assert_eq!(
            fs::read_to_string(dir.join("env")).unwrap().trim(),
            format!("{}|obscura|{}|close --all", dir.display(), engine.display()),
            "desativar encerra o navegador, isolado do usuário"
        );

        browser.remove().unwrap();
        assert!(!dir.exists() && !browser.status().installed);
    }

    #[test]
    fn browser_legacy_activation_and_failed_shutdown() {
        let tmp = tempfile::tempdir().unwrap();
        let browser = browser(tmp.path(), None);
        browser.install(Engine::Chrome).unwrap();
        wait(&browser);
        fs::write(browser.dir.join("enabled"), "").unwrap();
        browser.install(Engine::Obscura).unwrap();
        wait(&browser);
        browser.set_engine(Engine::Obscura).unwrap();
        assert_eq!(browser.status().enabled_engines, ["chrome"]);
        browser.invocation(Some("chrome"), false).unwrap();
        fs::write(browser.binary(), "#!/bin/sh\nexit 1\n").unwrap();
        assert!(browser.set_enabled(Engine::Chrome, false).is_err());
        assert!(
            browser.live(),
            "não anunciar sucesso se o motor não encerrou"
        );
    }

    #[test]
    fn wrong_checksum_installs_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let browser = browser(tmp.path(), Some("00"));
        browser.install(Engine::Obscura).unwrap();
        let status = wait(&browser);
        eprintln!("checksum errado: {status:?}");
        assert!(!status.installed);
        assert!(status.error.unwrap().contains("SHA-256"));
        assert!(!tmp.path().join("official").exists());
    }

    /// Download real dos dois motores (cerca de 227 MB): `cargo test -p flux-daemon -- --ignored official`.
    #[test]
    #[ignore = "usa a rede"]
    fn installs_the_pinned_release_for_real() {
        let tmp = tempfile::tempdir().unwrap();
        let percents = Arc::new(Mutex::new(Vec::new()));
        let mut browser = Browser::new(tmp.path().join("official"), tmp.path(), Arc::new(|| {}));
        let (probe, seen) = (browser.clone(), percents.clone());
        browser.notify = Arc::new(move || {
            seen.lock().unwrap().extend(probe.job().percent);
        });
        browser.install(Engine::Obscura).unwrap();
        let started = std::time::Instant::now();
        while browser.job().running {
            std::thread::sleep(Duration::from_secs(10));
            let status = browser.status();
            eprintln!(
                "{}s {:?} {:?}",
                started.elapsed().as_secs(),
                status.stage,
                status.percent
            );
            if started.elapsed() > Duration::from_secs(1200) {
                browser.cancel();
                panic!("download não terminou em 20 min");
            }
        }
        let status = browser.status();
        // Copia: `remove` avisa e usa a mesma trava.
        let percents = percents.lock().unwrap().clone();
        eprintln!(
            "{status:?}\npercentuais: {}, último {:?}",
            percents.len(),
            percents.last()
        );
        assert!(status.installed, "{:?}", status.error);
        assert!(!percents.is_empty());
        // O agent-browser fixado abre uma página local com o Obscura baixado.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in server.incoming().flatten() {
                let _ = std::io::Read::read(&mut stream, &mut [0u8; 2048]);
                let body = "<title>ok-flux</title>";
                let _ = std::io::Write::write_all(
                    &mut stream,
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
        });
        browser.set_enabled(Engine::Obscura, true).unwrap();
        for engine in [Engine::Obscura, Engine::Chrome] {
            browser.install(engine).unwrap();
            while browser.job().running {
                std::thread::sleep(Duration::from_secs(2));
            }
            browser.set_enabled(engine, true).unwrap();
            browser.set_engine(engine).unwrap();
            let status = browser.status();
            eprintln!("{engine:?}: {:?} {:?}", status.engines, status.error);
            assert_eq!(status.engine, engine.id(), "{:?}", status.error);
            for args in [vec!["open", url.as_str()], vec!["get", "title"]] {
                let out = browser
                    .command(engine, &args)
                    .unwrap()
                    // O Obscura bloqueia endereços locais por padrão.
                    .env("OBSCURA_ALLOW_PRIVATE_NETWORK", "1")
                    .output()
                    .unwrap();
                let text = String::from_utf8_lossy(&out.stdout).into_owned();
                eprintln!("{args:?}: {text}{}", String::from_utf8_lossy(&out.stderr));
                assert!(out.status.success());
                if args[0] == "get" {
                    assert!(text.contains("ok-flux"));
                }
            }
            let running = processes_under(tmp.path());
            let sandboxless = running.iter().any(|c| c.contains("--no-sandbox"));
            eprintln!(
                "{engine:?}: {} processos, sem sandbox: {sandboxless}",
                running.len()
            );
            assert!(!sandboxless, "{running:?}");
            let frame = if matches!(engine, Engine::Chrome) {
                tokio::runtime::Runtime::new().unwrap().block_on(async {
                    let (out, mut events) = tokio::sync::mpsc::channel(2);
                    let (_input, received) = tokio::sync::mpsc::channel(2);
                    tokio::spawn(crate::view::watch(
                        browser.stream_file(false),
                        out,
                        received,
                    ));
                    tokio::time::timeout(Duration::from_secs(8), events.recv())
                        .await
                        .ok()
                        .flatten()
                })
            } else {
                None
            };
            browser
                .command(engine, &["close"])
                .unwrap()
                .output()
                .unwrap();
            if matches!(engine, Engine::Chrome) {
                let frame = frame.expect("o painel não recebeu a tela do Chrome");
                assert_eq!(frame["method"], "browser.frame");
                assert!(
                    frame["params"]["data"]
                        .as_str()
                        .unwrap()
                        .starts_with("/9j/")
                );
            }
            std::thread::sleep(Duration::from_secs(2));
            assert_eq!(processes_under(tmp.path()), Vec::<String>::new());
        }
        browser.remove().unwrap();
    }

    #[test]
    fn cancel_stops_a_stuck_download_and_leaves_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        // Aceita a conexão e nunca responde.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut browser = browser(tmp.path(), None);
        let release = browser.release.as_mut().unwrap();
        release.url = format!("http://{}/ab", server.local_addr().unwrap());
        release.protocol = "=http";

        browser.install(Engine::Obscura).unwrap();
        let (_connection, _) = server.accept().unwrap();
        browser.cancel();
        let status = wait(&browser);
        eprintln!("após cancelar: {status:?}");
        assert!(!status.installed && status.stage.is_none() && status.error.is_none());
        assert!(!tmp.path().join("official").exists());
    }

    #[test]
    fn second_engine_is_added_switched_and_never_breaks_the_first() {
        let tmp = tempfile::tempdir().unwrap();
        let mut browser = browser(tmp.path(), None);
        browser.install(Engine::Obscura).unwrap();
        wait(&browser);
        browser.set_enabled(Engine::Obscura, true).unwrap();

        // Download ruim do segundo motor: o primeiro continua valendo.
        let good = browser.release.clone().unwrap();
        browser.release.as_mut().unwrap().chrome_sha256 = "00".into();
        browser.install(Engine::Chrome).unwrap();
        let status = wait(&browser);
        eprintln!("chrome com checksum errado: {status:?}");
        assert!(status.error.unwrap().contains("SHA-256"));
        assert!(status.installed && status.enabled);
        assert_eq!(status.engines, ["obscura"]);

        browser.release = Some(good);
        browser.install(Engine::Chrome).unwrap();
        let status = wait(&browser);
        assert_eq!(status.engines, ["chrome", "obscura"]);
        assert_eq!(status.engine, "obscura");
        assert!(browser.invocation(Some("chrome"), false).is_err());
        browser.set_enabled(Engine::Chrome, true).unwrap();
        browser.set_engine(Engine::Chrome).unwrap();
        let other = browser.invocation(Some("obscura"), false).unwrap();
        let run = browser.invocation(None, false).unwrap();
        assert_eq!(run["env"]["AGENT_BROWSER_ENGINE"], "chrome");

        assert_ne!(
            other["env"]["AGENT_BROWSER_SOCKET_DIR"],
            run["env"]["AGENT_BROWSER_SOCKET_DIR"]
        );
        browser.set_enabled(Engine::Chrome, false).unwrap();
        assert_eq!(
            browser.invocation(None, false).unwrap()["env"]["AGENT_BROWSER_ENGINE"],
            "obscura"
        );
        assert!(!browser.live());
        browser.set_engine(Engine::Obscura).unwrap();
        assert_eq!(browser.status().engine, "obscura");
    }

    #[test]
    #[ignore = "requer os dois motores instalados em FLUX_BROWSER_FIXTURE"]
    fn browser_real_independent_sessions() {
        let source = PathBuf::from(std::env::var_os("FLUX_BROWSER_FIXTURE").unwrap());
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("plugin");
        fs::create_dir(&dir).unwrap();
        for name in [
            "agent-browser",
            "chrome-headless-shell-linux64",
            "obscura",
            "installed",
        ] {
            std::os::unix::fs::symlink(source.join(name), dir.join(name)).unwrap();
        }
        let browser = Browser::new(dir, tmp.path(), Arc::new(|| {}));
        let run = |engine, args: &[&str]| {
            let out = browser.command(engine, args).unwrap().output().unwrap();
            eprintln!(
                "{engine:?} {args:?}: {} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(out.status.success());
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for engine in Engine::ALL {
                browser.set_enabled(engine, true).unwrap();
                run(engine, &["open", "about:blank"]);
            }
            for engine in Engine::ALL {
                let other = if engine == Engine::Chrome {
                    Engine::Obscura
                } else {
                    Engine::Chrome
                };
                let pid = |e: Engine| browser.sockets.join(e.id()).join("default.pid");
                let survivor = fs::read_to_string(pid(other)).unwrap();
                let stopped = fs::read_to_string(pid(engine)).unwrap();
                let mut pending = browser
                    .command(engine, &["wait", "15000"])
                    .unwrap()
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                std::thread::sleep(Duration::from_millis(200));
                let start = std::time::Instant::now();
                browser.set_enabled(engine, false).unwrap();
                let _ = pending.wait().unwrap();
                eprintln!("desativação durante tarefa: {:?}", start.elapsed());
                assert!(start.elapsed() < Duration::from_secs(5));
                run(other, &["get", "url"]);
                assert_eq!(fs::read_to_string(pid(other)).unwrap(), survivor);
                assert!(!pid(engine).exists());
                eprintln!("encerrado {stopped}, preservado {survivor}");
                browser.set_enabled(engine, true).unwrap();
                run(engine, &["open", "about:blank"]);
            }
        }));
        browser.close_sessions().unwrap();
        if let Err(error) = result {
            std::panic::resume_unwind(error);
        }
    }

    /// Linhas de comando dos processos cujo executável está sob `dir`.
    fn processes_under(dir: &Path) -> Vec<String> {
        let dir = dir.display().to_string();
        fs::read_dir("/proc")
            .unwrap()
            .filter_map(|e| fs::read(e.ok()?.path().join("cmdline")).ok())
            .map(|c| String::from_utf8_lossy(&c).replace('\0', " "))
            .filter(|c| c.starts_with(&dir))
            .collect()
    }

    #[test]
    fn typed_address_is_completed_and_restricted() {
        assert_eq!(address("exemplo.com").unwrap(), "https://exemplo.com");
        assert_eq!(address("localhost:8000").unwrap(), "http://localhost:8000");
        assert_eq!(address("/tmp/a.html").unwrap(), "file:///tmp/a.html");
        assert!(address("chrome://settings").is_err());
        assert!(address("--args=--no-sandbox").is_err());
    }

    #[test]
    fn percent_comes_from_the_latest_progress() {
        assert_eq!(last_percent("### 5.0%\r###### 45.3%"), Some(45));
        assert_eq!(last_percent("100.0%"), Some(100));
        assert_eq!(last_percent("sem progresso"), None);
    }
}
