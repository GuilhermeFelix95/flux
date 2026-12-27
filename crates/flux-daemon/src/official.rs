//! Plugin oficial Navegador (agent-browser): baixado só quando o usuário pede.

use std::{
    fs,
    io::Read,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::{Context, Result, bail};
use flux_protocol::OfficialPlugin;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub const BROWSER_ID: &str = "browser";
const IDLE_TIMEOUT_MS: &str = "600000";
/// Conexões tentadas antes de aceitar uma velocidade baixa.
const FAST_ATTEMPTS: u32 = 5;

/// O que baixar. A versão é fixada: só muda numa atualização do Flux.
#[derive(Clone)]
pub struct Release {
    pub version: &'static str,
    pub url: String,
    pub sha256: String,
    /// Pacote `.tar.gz` do Obscura, o motor que desenha as páginas.
    pub engine_url: String,
    pub engine_sha256: String,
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
            engine_url: "https://github.com/h4ckf0r0day/obscura/releases/download/v0.3.0/obscura-x86_64-linux.tar.gz"
                .into(),
            engine_sha256: "ec768f4ebe0148c32985e62114397a86974691e9f0364d14b24057aab4df1bdd".into(),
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

    fn engine(&self) -> PathBuf {
        self.dir.join("obscura")
    }

    fn installed_version(&self) -> Option<String> {
        fs::read_to_string(self.dir.join("installed"))
            .ok()
            .filter(|_| self.engine().exists())
    }

    pub fn status(&self) -> OfficialPlugin {
        let installed = self.installed_version();
        let job = self.job();
        OfficialPlugin {
            id: BROWSER_ID.into(),
            name: "Navegador".into(),
            description: "Veja páginas HTML e sites dentro do Flux.".into(),
            version: installed
                .clone()
                .or_else(|| self.release.as_ref().map(|r| r.version.into()))
                .unwrap_or_default(),
            supported: self.release.is_some(),
            installed: installed.is_some(),
            enabled: installed.is_some() && self.dir.join("enabled").exists(),
            stage: job.stage.clone(),
            percent: job.percent,
            error: job.error.clone(),
        }
    }

    /// Baixa em uma thread; o andamento chega por `notify`.
    pub fn install(&self) -> Result<()> {
        let release = self
            .release
            .clone()
            .context("o Navegador ainda não tem pacote para este sistema")?;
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
            let result = this.run_install(&release);
            let cancelled = this.job().cancelled;
            if result.is_err() || cancelled {
                let _ = fs::remove_dir_all(&this.dir);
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

    fn run_install(&self, release: &Release) -> Result<()> {
        // Sobras de uma instalação interrompida ou de outro motor.
        if self.dir.exists() {
            fs::remove_dir_all(&self.dir)?;
        }
        fs::create_dir_all(&self.dir)?;
        fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        self.progress("Baixando agent-browser…");
        self.download(release, &release.url, &release.sha256, &self.binary())?;
        fs::set_permissions(self.binary(), fs::Permissions::from_mode(0o700))?;

        self.progress("Baixando Obscura…");
        let package = self.dir.join("obscura.tar.gz");
        self.download(
            release,
            &release.engine_url,
            &release.engine_sha256,
            &package,
        )?;
        self.progress("Extraindo Obscura…");
        // Só o navegador: o `obscura-worker` do pacote serve à raspagem em lote.
        let mut tar = Command::new("tar");
        tar.arg("-xzf")
            .arg(&package)
            .arg("-C")
            .arg(&self.dir)
            .arg("obscura");
        self.run(tar, "extrair o Obscura")?;
        fs::remove_file(&package)?;
        fs::write(self.dir.join("installed"), release.version)?;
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
            match self.run(curl, "baixar os arquivos") {
                Ok(()) => break,
                Err(error) if attempt == FAST_ATTEMPTS || self.job().cancelled => {
                    return Err(error);
                }
                Err(_) => {}
            }
        }
        if sha256_of(&partial)? != sha256 {
            bail!("A verificação do arquivo falhou (SHA-256 diferente). Nada foi instalado.");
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
            bail!("Não foi possível {what}: {}", tail.trim());
        }
        Ok(())
    }

    /// `agent-browser` isolado: perfil e sockets próprios, sem os dados do usuário.
    fn command(&self, args: &[&str]) -> Result<Command> {
        fs::create_dir_all(&self.sockets)?;
        fs::set_permissions(&self.sockets, fs::Permissions::from_mode(0o700))?;
        let mut command = Command::new(self.binary());
        command.args(args).current_dir(&self.dir).envs(self.env());
        Ok(command)
    }

    fn env(&self) -> [(&'static str, String); 5] {
        let path = |p: PathBuf| p.to_string_lossy().into_owned();
        [
            ("HOME", path(self.dir.clone())),
            ("AGENT_BROWSER_SOCKET_DIR", path(self.sockets.clone())),
            ("AGENT_BROWSER_ENGINE", "obscura".into()),
            ("AGENT_BROWSER_EXECUTABLE_PATH", path(self.engine())),
            ("AGENT_BROWSER_IDLE_TIMEOUT_MS", IDLE_TIMEOUT_MS.into()),
        ]
    }

    /// Como rodar o navegador de fora do daemon (`flux browser`); só com o plugin ativo.
    pub fn invocation(&self) -> Result<Value> {
        if !self.status().enabled {
            bail!("o Navegador está desativado: ative em Configurações → Plugins");
        }
        // Cria a pasta dos sockets.
        self.command(&[])?;
        let env: Map<String, Value> = self
            .env()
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
    pub fn close_sessions(&self) {
        if self.installed_version().is_none() {
            return;
        }
        if let Ok(mut command) = self.command(&["close", "--all"]) {
            let _ = command.stdin(Stdio::null()).output();
        }
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<()> {
        if self.installed_version().is_none() {
            bail!("o Navegador não está instalado");
        }
        let flag = self.dir.join("enabled");
        if enabled {
            fs::write(flag, "")?;
        } else {
            self.close_sessions();
            let _ = fs::remove_file(flag);
        }
        (self.notify)();
        Ok(())
    }

    pub fn remove(&self) -> Result<()> {
        if self.job().running {
            bail!("cancele o download antes de remover");
        }
        self.close_sessions();
        if self.dir.exists() {
            fs::remove_dir_all(&self.dir)?;
        }
        (self.notify)();
        Ok(())
    }
}

fn sha256_of(path: &Path) -> Result<String> {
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
fn last_percent(output: &str) -> Option<u8> {
    let head = &output[..output.rfind('%')?];
    let start = head
        .rfind(|c: char| !c.is_ascii_digit() && c != '.')
        .map_or(0, |i| i + 1);
    let value: f32 = head[start..].parse().ok()?;
    (0.0..=100.0).contains(&value).then_some(value as u8)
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
        let release = Release {
            version: "9.9.9",
            url: format!("file://{}", asset.display()),
            sha256: sha256.map_or_else(|| sha256_of(&asset).unwrap(), str::to_owned),
            engine_url: format!("file://{}", package.display()),
            engine_sha256: sha256_of(&package).unwrap(),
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

        browser.install().unwrap();
        let status = wait(&browser);
        eprintln!("após instalar: {status:?}");
        assert!(status.installed && !status.enabled);
        assert_eq!(status.version, "9.9.9");
        let dir = tmp.path().join("official");
        let engine = dir.join("obscura");
        assert!(engine.exists() && !dir.join("obscura.tar.gz").exists());

        browser.set_enabled(true).unwrap();
        assert!(browser.status().enabled);
        let run = browser.invocation().unwrap();
        assert_eq!(run["env"]["AGENT_BROWSER_ENGINE"], "obscura");
        browser.set_enabled(false).unwrap();
        assert!(!browser.status().enabled);
        let refused = browser.invocation().unwrap_err().to_string();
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
    fn wrong_checksum_installs_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let browser = browser(tmp.path(), Some("00"));
        browser.install().unwrap();
        let status = wait(&browser);
        eprintln!("checksum errado: {status:?}");
        assert!(!status.installed);
        assert!(status.error.unwrap().contains("SHA-256"));
        assert!(!tmp.path().join("official").exists());
    }

    /// Download real (cerca de 95 MB): `cargo test -p flux-daemon -- --ignored official`.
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
        browser.install().unwrap();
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
        for args in [vec!["open", url.as_str()], vec!["get", "title"]] {
            let out = browser
                .command(&args)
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

        browser.install().unwrap();
        let (_connection, _) = server.accept().unwrap();
        browser.cancel();
        let status = wait(&browser);
        eprintln!("após cancelar: {status:?}");
        assert!(!status.installed && status.stage.is_none() && status.error.is_none());
        assert!(!tmp.path().join("official").exists());
    }

    #[test]
    fn percent_comes_from_the_latest_progress() {
        assert_eq!(last_percent("### 5.0%\r###### 45.3%"), Some(45));
        assert_eq!(last_percent("100.0%"), Some(100));
        assert_eq!(last_percent("sem progresso"), None);
    }
}
