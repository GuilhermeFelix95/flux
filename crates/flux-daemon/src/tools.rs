//! CLIs de agentes: detecta, instala na pasta do Flux (sem terminal nem senha) e atualiza.
//!
//! Layout: `<dir>/bin` (links e atalhos, no fim do `PATH`) e `<dir>/<id>/<versão>`.

use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{AgentTool, tr, trf};
use serde_json::Value;

use crate::official::{last_percent, sha256_of};

const CHECK_EVERY: Duration = Duration::from_secs(3600);
const AUTH_EVERY: Duration = Duration::from_secs(2);
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// `PATH` do daemon acrescido das pastas onde as CLIs costumam cair. O que o usuário
/// já tinha continua na frente.
pub fn search_path(agents: &Path) -> Option<OsString> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let extra = home
        .iter()
        .flat_map(|h| [h.join(".local/bin"), h.join(".opencode/bin")])
        .chain([agents.join("bin")]);
    for dir in extra {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).ok()
}

#[derive(Clone, Copy)]
enum Package {
    /// `.tar.gz` de um release do GitHub; cada par é (arquivo no pacote, nome do comando).
    Archive {
        repo: &'static str,
        asset: &'static str,
        files: &'static [(&'static str, &'static str)],
    },
    /// Executável solto num release do GitHub.
    Binary {
        repo: &'static str,
        asset: &'static str,
        name: &'static str,
    },
    /// Manifesto do Antigravity.
    Antigravity,
    /// Feed do Grok: a versão em `latest` e um executável solto com o `.sha256`.
    Grok,
    /// Pacote npm, rodado por um Node portátil.
    Npm {
        package: &'static str,
        bins: &'static [&'static str],
    },
}

struct Tool {
    id: &'static str,
    name: &'static str,
    /// Cada grupo precisa de ao menos um dos comandos.
    needs: &'static [&'static [&'static str]],
    /// Comando que informa versão, login e atualização.
    cli: &'static [&'static str],
    login: &'static [&'static str],
    update: &'static str,
    package: Package,
}

const TOOLS: [Tool; 6] = [
    Tool {
        id: "claude",
        name: "Claude Code",
        needs: &[&["claude"], &["claude-agent-acp"]],
        cli: &["claude"],
        login: &["auth", "login"],
        update: "update",
        package: Package::Archive {
            repo: "agentclientprotocol/claude-agent-acp",
            asset: "claude-agent-acp-linux-x64.tar.gz",
            files: &[
                ("claude", "claude"),
                ("claude-agent-acp", "claude-agent-acp"),
            ],
        },
    },
    Tool {
        id: "codex",
        name: "Codex",
        needs: &[&["codex"], &["codex-acp"]],
        cli: &["codex"],
        login: &["login"],
        update: "update",
        package: Package::Npm {
            package: "@agentclientprotocol/codex-acp",
            bins: &["codex", "codex-acp"],
        },
    },
    Tool {
        id: "opencode",
        name: "OpenCode",
        needs: &[&["opencode-cli", "opencode"]],
        cli: &["opencode-cli", "opencode"],
        login: &["auth", "login"],
        update: "upgrade",
        package: Package::Archive {
            repo: "sst/opencode",
            asset: "opencode-linux-x64.tar.gz",
            files: &[("opencode", "opencode-cli"), ("opencode", "opencode")],
        },
    },
    Tool {
        id: "antigravity",
        name: "Antigravity",
        needs: &[&["agy"]],
        cli: &["agy"],
        login: &["login"],
        update: "update",
        package: Package::Antigravity,
    },
    Tool {
        id: "grok",
        name: "Grok",
        needs: &[&["grok"]],
        cli: &["grok"],
        login: &["login"],
        update: "update",
        package: Package::Grok,
    },
    Tool {
        id: "pi",
        name: "Pi",
        needs: &[&["omp", "pi-acp", "omp-acp"]],
        cli: &["omp"],
        login: &["login"],
        update: "update",
        package: Package::Binary {
            repo: "can1357/oh-my-pi",
            asset: "omp-linux-x64",
            name: "omp",
        },
    },
];

/// De onde vêm os arquivos. Só os testes trocam.
#[derive(Clone)]
pub struct Sources {
    pub github: String,
    pub claude: String,
    pub npm: String,
    pub node: String,
    pub antigravity: String,
    pub grok: String,
    /// Protocolo aceito pelo `curl`.
    pub protocol: &'static str,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            github: "https://api.github.com".into(),
            claude: "https://downloads.claude.ai/claude-code-releases".into(),
            npm: "https://registry.npmjs.org".into(),
            node: "https://nodejs.org/dist".into(),
            antigravity: "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app"
                .into(),
            grok: "https://x.ai/cli/unified".into(),
            protocol: "=https",
        }
    }
}

enum Checksum {
    Sha256(String),
    Sha512(String),
    /// O próprio npm confere a integridade.
    Npm,
}

struct Release {
    version: String,
    url: String,
    checksum: Checksum,
}

#[derive(Default)]
struct Job {
    busy: bool,
    cancelled: bool,
    percent: Option<u8>,
    error: Option<String>,
    group: Option<i32>,
}

#[derive(Default)]
struct State {
    jobs: HashMap<&'static str, Job>,
    logins: HashMap<&'static str, bool>,
    updates: HashMap<&'static str, String>,
    versions: HashMap<&'static str, String>,
    checked: Option<Instant>,
    authed: Option<Instant>,
    checking: bool,
    authing: bool,
}

type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct Tools {
    dir: PathBuf,
    /// Vazio: usa o `PATH` do processo.
    path: Vec<PathBuf>,
    sources: Sources,
    state: Arc<Mutex<State>>,
    notify: Notify,
}

impl Tools {
    pub fn new(dir: PathBuf, notify: Notify) -> Self {
        Self::with_sources(dir, Vec::new(), Sources::default(), notify)
    }

    pub fn with_sources(
        dir: PathBuf,
        path: Vec<PathBuf>,
        sources: Sources,
        notify: Notify,
    ) -> Self {
        Self {
            dir,
            path,
            sources,
            state: Arc::default(),
            notify,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn bin(&self) -> PathBuf {
        self.dir.join("bin")
    }

    fn find(&self, names: &[&str]) -> Option<PathBuf> {
        let dirs = if self.path.is_empty() {
            std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default()
        } else {
            self.path.clone()
        };
        let extensions: &[&str] = if cfg!(windows) {
            &[".exe", ".cmd", ".bat"]
        } else {
            &[""]
        };
        names.iter().find_map(|name| {
            dirs.iter()
                .flat_map(|dir| {
                    extensions
                        .iter()
                        .map(move |e| dir.join(format!("{name}{e}")))
                })
                // `/usr/bin/opencode` é o aplicativo de janela, não a CLI.
                .find(|path| path.is_file() && path != Path::new("/usr/bin/opencode"))
        })
    }

    fn installed(&self, tool: &Tool) -> bool {
        tool.needs.iter().all(|names| self.find(names).is_some())
    }

    /// Instalada pelo Flux: a CLI em uso é a da pasta dele.
    fn managed(&self, tool: &Tool) -> bool {
        self.find(tool.cli)
            .is_some_and(|path| path.starts_with(&self.dir))
    }

    fn managed_version(&self, id: &str) -> Option<String> {
        fs::read_to_string(self.dir.join(id).join("version")).ok()
    }

    pub fn list(&self) -> Vec<AgentTool> {
        self.refresh_logins();
        let state = self.state();
        TOOLS
            .iter()
            .map(|tool| {
                let installed = self.installed(tool);
                let managed = installed && self.managed(tool);
                let job = state.jobs.get(tool.id);
                let login_command = self
                    .find(tool.cli)
                    .map(|cli| {
                        std::iter::once(cli.to_string_lossy().into_owned())
                            .chain(tool.login.iter().map(|a| (*a).to_owned()))
                            .collect()
                    })
                    .unwrap_or_default();
                AgentTool {
                    id: tool.id.into(),
                    name: tool.name.into(),
                    installed,
                    logged_in: state.logins.get(tool.id).copied().filter(|_| installed),
                    managed,
                    version: if managed {
                        self.managed_version(tool.id)
                    } else {
                        state.versions.get(tool.id).cloned()
                    },
                    update: state.updates.get(tool.id).cloned().filter(|_| installed),
                    busy: job.is_some_and(|j| j.busy),
                    percent: job.and_then(|j| j.percent),
                    error: job.and_then(|j| j.error.clone()),
                    login_command,
                }
            })
            .collect()
    }

    pub fn install(&self, id: &str) -> Result<()> {
        let tool = lookup(id)?;
        ensure!(
            cfg!(all(target_os = "linux", target_arch = "x86_64")),
            tr!(
                "ainda não há instalação automática para este sistema",
                "automatic installation is not available for this system yet"
            )
        );
        self.spawn(tool, |this, tool| this.run_install(tool));
        Ok(())
    }

    /// A do Flux é baixada de novo; a instalada por fora usa o próprio atualizador.
    pub fn update(&self, id: &str) -> Result<()> {
        let tool = lookup(id)?;
        if self.managed(tool) {
            return self.install(id);
        }
        let cli = self.find(tool.cli).context(tr!(
            "o agente não está instalado",
            "the agent is not installed"
        ))?;
        self.spawn(tool, move |this, tool| {
            let wanted = this.latest_cli(tool)?;
            let mut command = Command::new(&cli);
            command.arg(tool.update);
            this.run(tool.id, command)?;
            let now = probe_version(&cli);
            ensure!(
                now.as_deref().is_some_and(|now| !newer(&wanted, now)),
                trf!(
                    "Não foi possível atualizar sozinho. Atualize o {} pelo mesmo programa que o instalou.",
                    "Could not update automatically. Update {} with the same program that installed it.",
                    tool.name
                )
            );
            if let Some(now) = now {
                this.state().versions.insert(tool.id, now);
            }
            Ok(())
        });
        Ok(())
    }

    pub fn cancel(&self, id: &str) {
        let mut state = self.state();
        if let Some((_, job)) = state.jobs.iter_mut().find(|(key, _)| **key == id)
            && job.busy
        {
            job.cancelled = true;
            if let Some(group) = job.group {
                #[cfg(unix)]
                unsafe {
                    libc::kill(-group, libc::SIGTERM)
                };
                #[cfg(windows)]
                flux_protocol::os::kill_tree(group as u32);
            }
        }
    }

    fn spawn(
        &self,
        tool: &'static Tool,
        work: impl FnOnce(&Self, &'static Tool) -> Result<()> + Send + 'static,
    ) {
        {
            let mut state = self.state();
            let job = state.jobs.entry(tool.id).or_default();
            if job.busy {
                return;
            }
            *job = Job {
                busy: true,
                ..Job::default()
            };
        }
        (self.notify)();
        let this = self.clone();
        std::thread::spawn(move || {
            let result = work(&this, tool);
            let mut state = this.state();
            let cancelled = state.jobs.get(tool.id).is_some_and(|j| j.cancelled);
            if result.is_ok() {
                state.updates.remove(tool.id);
                state.authed = None;
            }
            state.jobs.insert(
                tool.id,
                Job {
                    error: result
                        .err()
                        .filter(|_| !cancelled)
                        .map(|e| format!("{e:#}")),
                    ..Job::default()
                },
            );
            drop(state);
            (this.notify)();
        });
    }

    fn run_install(&self, tool: &Tool) -> Result<()> {
        let release = self.resolve(tool)?;
        let home = self.dir.join(tool.id);
        let staging = home.join("staging");
        let _ = fs::remove_dir_all(&staging);
        fs::create_dir_all(&staging)?;
        crate::compat::set_mode(&self.dir, 0o700)?;
        fs::create_dir_all(self.bin())?;
        let result = self.unpack(tool, &release, &staging);
        if result.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        result?;

        let previous = self.managed_version(tool.id);
        let version = home.join(&release.version);
        let _ = fs::remove_dir_all(&version);
        fs::rename(&staging, &version)?;
        self.link(tool, &version)?;
        fs::write(home.join("version"), &release.version)?;
        // A versão anterior fica: pode haver um agente rodando a partir dela.
        for entry in fs::read_dir(&home)?.flatten() {
            let name = entry.file_name();
            if entry.path().is_dir()
                && name != release.version.as_str()
                && previous.as_deref().is_none_or(|p| name != p)
            {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        Ok(())
    }

    fn unpack(&self, tool: &Tool, release: &Release, staging: &Path) -> Result<()> {
        match tool.package {
            Package::Npm { package, .. } => {
                let node = self.node(tool.id)?;
                let mut command = Command::new(node.join("bin/node"));
                command
                    .arg(node.join("lib/node_modules/npm/bin/npm-cli.js"))
                    .args(["install", "--no-audit", "--no-fund", "--prefix"])
                    .arg(staging)
                    .arg(format!("{package}@{}", release.version))
                    .env(
                        "PATH",
                        format!(
                            "{}:{}",
                            node.join("bin").display(),
                            std::env::var("PATH").unwrap_or_default()
                        ),
                    )
                    .env("npm_config_cache", self.dir.join("npm-cache"));
                self.run(tool.id, command)
            }
            Package::Grok => {
                let target = staging.join("grok");
                self.download(tool.id, release, &target)?;
                crate::compat::set_mode(target, 0o700)?;
                Ok(())
            }
            Package::Binary { name, .. } => {
                let target = staging.join(name);
                self.download(tool.id, release, &target)?;
                crate::compat::set_mode(target, 0o700)?;
                Ok(())
            }
            Package::Archive { files, .. } => {
                self.extract(tool.id, release, staging)?;
                for (file, _) in files {
                    ensure!(
                        staging.join(file).is_file(),
                        trf!("o pacote veio sem {file}", "the package is missing {file}")
                    );
                }
                Ok(())
            }
            Package::Antigravity => {
                self.extract(tool.id, release, staging)?;
                ensure!(
                    staging.join("antigravity").is_file(),
                    tr!(
                        "o pacote veio sem o executável",
                        "the package has no executable"
                    )
                );
                Ok(())
            }
        }
    }

    fn extract(&self, id: &'static str, release: &Release, into: &Path) -> Result<()> {
        let archive = into.join("package.tar.gz");
        self.download(id, release, &archive)?;
        let mut tar = Command::new("tar");
        tar.arg("-xzf").arg(&archive).arg("-C").arg(into);
        self.run(id, tar)?;
        fs::remove_file(archive)?;
        Ok(())
    }

    fn link(&self, tool: &Tool, version: &Path) -> Result<()> {
        match tool.package {
            Package::Archive { files, .. } => {
                for (file, name) in files {
                    self.symlink(&version.join(file), name)?;
                }
            }
            Package::Binary { name, .. } => self.symlink(&version.join(name), name)?,
            Package::Antigravity => self.symlink(&version.join("antigravity"), "agy")?,
            Package::Grok => self.symlink(&version.join("grok"), "grok")?,
            Package::Npm { bins, .. } => {
                let node = self.dir.join("node/current/bin");
                for name in bins {
                    let script = version.join("node_modules/.bin").join(name);
                    ensure!(
                        script.exists(),
                        trf!("o pacote veio sem {name}", "the package is missing {name}")
                    );
                    let shim = format!(
                        "#!/bin/sh\nPATH={}:\"$PATH\" exec {} {} \"$@\"\n",
                        quoted(&node),
                        quoted(&node.join("node")),
                        quoted(&script)
                    );
                    let temp = self.bin().join(format!(".{name}"));
                    fs::write(&temp, shim)?;
                    crate::compat::set_mode(&temp, 0o700)?;
                    fs::rename(temp, self.bin().join(name))?;
                }
            }
        }
        Ok(())
    }

    fn symlink(&self, target: &Path, name: &str) -> Result<()> {
        let temp = self.bin().join(format!(".{name}"));
        let _ = fs::remove_file(&temp);
        crate::compat::set_mode(target, 0o700)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, &temp)?;
        #[cfg(windows)]
        fs::copy(target, &temp).map(drop)?;
        fs::rename(temp, self.bin().join(name))?;
        Ok(())
    }

    /// Node portátil da versão LTS, baixado uma vez.
    fn node(&self, id: &'static str) -> Result<PathBuf> {
        let current = self.dir.join("node/current");
        if current.join("bin/node").is_file() {
            return Ok(current);
        }
        let index = self.json(&format!("{}/index.json", self.sources.node))?;
        let version = index
            .as_array()
            .and_then(|all| all.iter().find(|v| !v["lts"].is_boolean()))
            .and_then(|v| v["version"].as_str())
            .context("node: index.json")?
            .to_owned();
        let file = format!("node-{version}-linux-x64.tar.gz");
        let sums = self.text(&format!("{}/{version}/SHASUMS256.txt", self.sources.node))?;
        let sha = sums
            .lines()
            .filter_map(|line| line.split_once("  "))
            .find(|(_, name)| *name == file)
            .map(|(sha, _)| sha.to_owned())
            .context("node: SHASUMS256.txt")?;
        let release = Release {
            url: format!("{}/{version}/{file}", self.sources.node),
            checksum: Checksum::Sha256(sha),
            version,
        };
        let staging = self.dir.join("node/staging");
        let _ = fs::remove_dir_all(&staging);
        fs::create_dir_all(&staging)?;
        self.extract(id, &release, &staging)?;
        let _ = fs::remove_dir_all(&current);
        fs::rename(
            staging.join(format!("node-{}-linux-x64", release.version)),
            &current,
        )?;
        let _ = fs::remove_dir_all(staging);
        Ok(current)
    }

    fn resolve(&self, tool: &Tool) -> Result<Release> {
        match tool.package {
            Package::Archive { repo, asset, .. } | Package::Binary { repo, asset, .. } => {
                let latest = self.github(repo)?;
                let found = latest["assets"]
                    .as_array()
                    .and_then(|all| all.iter().find(|a| a["name"] == asset))
                    .context(trf!(
                        "a versão mais nova não tem {asset}",
                        "the latest release has no {asset}"
                    ))?;
                // Sem a soma publicada, nada é instalado.
                let sha = found["digest"]
                    .as_str()
                    .and_then(|d| d.strip_prefix("sha256:"))
                    .context(tr!(
                        "a versão mais nova não informa o SHA-256",
                        "the latest release has no SHA-256"
                    ))?;
                Ok(Release {
                    version: version_of(latest["tag_name"].as_str().unwrap_or(""))?,
                    url: found["browser_download_url"]
                        .as_str()
                        .context("browser_download_url")?
                        .into(),
                    checksum: Checksum::Sha256(sha.into()),
                })
            }
            Package::Antigravity => {
                let manifest = self.antigravity()?;
                Ok(Release {
                    version: version_of(manifest["version"].as_str().unwrap_or(""))?,
                    url: manifest["url"].as_str().context("url")?.into(),
                    checksum: Checksum::Sha512(
                        manifest["sha512"].as_str().context("sha512")?.into(),
                    ),
                })
            }
            Package::Grok => {
                let feed = &self.sources.grok;
                let version = version_of(&self.text(&format!("{feed}/latest"))?)?;
                let url = format!("{feed}/agent-host-{version}-linux-x86_64");
                let sum = self.text(&format!("{url}.sha256"))?;
                let sha = sum.split_whitespace().next().context("sha256")?.to_owned();
                Ok(Release {
                    version,
                    url,
                    checksum: Checksum::Sha256(sha),
                })
            }
            Package::Npm { package, .. } => Ok(Release {
                version: self.npm(package)?,
                url: String::new(),
                checksum: Checksum::Npm,
            }),
        }
    }

    /// Versão mais nova da própria CLI, para as instaladas fora do Flux.
    fn latest_cli(&self, tool: &Tool) -> Result<String> {
        match tool.id {
            "claude" => version_of(&self.text(&format!("{}/latest", self.sources.claude))?),
            "codex" => self.npm("@openai/codex"),
            // A CLI antiga do Grok numera as versões de outro jeito e se atualiza sozinha.
            "grok" => {
                let unified = self
                    .find(tool.cli)
                    .and_then(|cli| probe(&cli, &["--version"]))
                    .is_some_and(|(_, text)| text.contains("[unified]"));
                ensure!(unified, "grok: outro canal de versões");
                Ok(self.resolve(tool)?.version)
            }
            _ => Ok(self.resolve(tool)?.version),
        }
    }

    fn github(&self, repo: &str) -> Result<Value> {
        self.json(&format!(
            "{}/repos/{repo}/releases/latest",
            self.sources.github
        ))
    }

    fn antigravity(&self) -> Result<Value> {
        self.json(&format!(
            "{}/manifests/linux_amd64.json",
            self.sources.antigravity
        ))
    }

    fn npm(&self, package: &str) -> Result<String> {
        let latest = self.json(&format!("{}/{package}/latest", self.sources.npm))?;
        version_of(latest["version"].as_str().unwrap_or(""))
    }

    fn json(&self, url: &str) -> Result<Value> {
        Ok(serde_json::from_str(&self.text(url)?)?)
    }

    fn text(&self, url: &str) -> Result<String> {
        let output = Command::new("curl")
            .args(["--proto", self.sources.protocol, "-fsSL"])
            .args(["--max-time", "30", "-A", "flux", url])
            .stdin(Stdio::null())
            .output()
            .context("curl")?;
        ensure!(
            output.status.success(),
            tr!(
                "Não foi possível consultar a versão. Confira sua internet.",
                "Could not check the version. Check your internet connection."
            )
        );
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn download(&self, id: &'static str, release: &Release, to: &Path) -> Result<()> {
        let mut curl = Command::new("curl");
        curl.args([
            "--proto",
            self.sources.protocol,
            "-fL",
            "--progress-bar",
            "--retry",
            "3",
            "-A",
            "flux",
            "-o",
        ])
        .arg(to)
        .arg(&release.url);
        self.run(id, curl).context(tr!(
            "Não foi possível baixar. Confira sua internet.",
            "Download failed. Check your internet connection."
        ))?;
        let matches = match &release.checksum {
            Checksum::Sha256(expected) => sha256_of(to)? == *expected,
            Checksum::Sha512(expected) => sha512_of(to)? == *expected,
            Checksum::Npm => true,
        };
        ensure!(
            matches,
            tr!(
                "A verificação do arquivo falhou. Nada foi instalado.",
                "File verification failed. Nothing was installed."
            )
        );
        Ok(())
    }

    /// Executa em grupo próprio, para cancelar, lendo o percentual impresso.
    fn run(&self, id: &'static str, mut command: Command) -> Result<()> {
        if self.state().jobs.get(id).is_some_and(|j| j.cancelled) {
            bail!("cancelado");
        }
        let (mut reader, writer) = std::io::pipe()?;
        command
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer);
        crate::compat::new_group(&mut command);
        let mut child: Child = command.spawn()?;
        // Solta as pontas de escrita para a leitura terminar com o processo.
        drop(command);
        if let Some(job) = self.state().jobs.get_mut(id) {
            job.group = i32::try_from(child.id()).ok();
        }
        let mut tail = String::new();
        let mut chunk = [0u8; 512];
        while let Ok(n @ 1..) = reader.read(&mut chunk) {
            tail.push_str(&String::from_utf8_lossy(&chunk[..n]));
            if let Some(percent) = last_percent(&tail) {
                let changed = self.state().jobs.get_mut(id).is_some_and(|job| {
                    let changed = job.percent != Some(percent);
                    job.percent = Some(percent);
                    changed
                });
                if changed {
                    (self.notify)();
                }
            }
            let keep: Vec<char> = tail.chars().rev().take(300).collect();
            tail = keep.into_iter().rev().collect();
        }
        let status = child.wait()?;
        if let Some(job) = self.state().jobs.get_mut(id) {
            job.group = None;
        }
        ensure!(status.success(), "{}", tail.trim());
        Ok(())
    }

    /// Chamada quando o app abre: atualiza as do Flux e avisa sobre as demais.
    pub fn check(&self) {
        {
            let mut state = self.state();
            if state.checking || state.checked.is_some_and(|at| at.elapsed() < CHECK_EVERY) {
                return;
            }
            state.checking = true;
        }
        let this = self.clone();
        std::thread::spawn(move || {
            this.check_now();
            let mut state = this.state();
            state.checking = false;
            state.checked = Some(Instant::now());
        });
    }

    fn check_now(&self) {
        for tool in TOOLS.iter().filter(|t| self.installed(t)) {
            if self.managed(tool) {
                // Sem internet, fica a versão atual.
                let Ok(release) = self.resolve(tool) else {
                    continue;
                };
                if self.managed_version(tool.id).as_ref() != Some(&release.version) {
                    self.spawn(tool, |this, tool| this.run_install(tool));
                }
                continue;
            }
            let Some(current) = self.find(tool.cli).and_then(|cli| probe_version(&cli)) else {
                continue;
            };
            let latest = self.latest_cli(tool).ok();
            let mut state = self.state();
            match latest.filter(|latest| newer(latest, &current)) {
                Some(latest) => state.updates.insert(tool.id, latest),
                None => state.updates.remove(tool.id),
            };
            state.versions.insert(tool.id, current);
            drop(state);
            (self.notify)();
        }
    }

    /// Estado de login em segundo plano: as CLIs demoram a responder.
    fn refresh_logins(&self) {
        {
            let mut state = self.state();
            if state.authing || state.authed.is_some_and(|at| at.elapsed() < AUTH_EVERY) {
                return;
            }
            state.authing = true;
        }
        let this = self.clone();
        std::thread::spawn(move || {
            let mut found = HashMap::new();
            for tool in TOOLS.iter().filter(|t| this.installed(t)) {
                if let Some(cli) = this.find(tool.cli)
                    && let Some(logged) = probe_login(tool.id, &cli)
                {
                    found.insert(tool.id, logged);
                }
            }
            let mut state = this.state();
            let changed = state.logins != found;
            state.logins = found;
            state.authing = false;
            state.authed = Some(Instant::now());
            drop(state);
            if changed {
                (this.notify)();
            }
        });
    }
}

fn lookup(id: &str) -> Result<&'static Tool> {
    TOOLS
        .iter()
        .find(|tool| tool.id == id)
        .with_context(|| trf!("agente desconhecido: {id}", "unknown agent: {id}"))
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

fn sha512_of(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha512};
    let mut file = fs::File::open(path)?;
    let mut hash = Sha512::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        match file.read(&mut chunk)? {
            0 => break,
            n => hash.update(&chunk[..n]),
        }
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Primeiro número de versão no texto (`rust-v0.1.2`, `omp/19.9.1`). O resultado vira
/// nome de pasta, então só dígitos, pontos e o sufixo de pré-lançamento passam.
fn version_of(text: &str) -> Result<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
        .find_map(|word| {
            let start = word.find(|c: char| c.is_ascii_digit())?;
            let version = word[start..].trim_end_matches(['.', '-']);
            (version.contains('.') && !version.contains("..")).then(|| version.to_owned())
        })
        .context(tr!("versão não reconhecida", "unrecognized version"))
}

fn newer(latest: &str, current: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        v.split('-')
            .next()
            .unwrap_or_default()
            .split('.')
            .map(|n| n.parse().unwrap_or(0))
            .collect()
    };
    parts(latest) > parts(current)
}

/// Saída de um comando curto, encerrado se demorar.
fn probe(cli: &Path, args: &[&str]) -> Option<(bool, String)> {
    let mut command = Command::new(cli);
    crate::compat::new_group(&mut command);
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().ok()? {
            break status;
        }
        if start.elapsed() > PROBE_TIMEOUT {
            crate::compat::kill_group(child.id());
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    Some((status.success(), reader.join().ok()?))
}

fn probe_version(cli: &Path) -> Option<String> {
    let (ok, text) = probe(cli, &["--version"])?;
    ok.then(|| version_of(&text).ok()).flatten()
}

/// `None`: a CLI não diz se há conta conectada.
fn probe_login(id: &str, cli: &Path) -> Option<bool> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    match id {
        "claude" => {
            let (_, text) = probe(cli, &["auth", "status"])?;
            serde_json::from_str::<Value>(&text).ok()?["loggedIn"].as_bool()
        }
        "codex" => probe(cli, &["login", "status"]).map(|(ok, _)| ok),
        // Arquivo presente confirma o login; ausente não prova o contrário.
        "opencode" => {
            let data = std::env::var_os("XDG_DATA_HOME")
                .map_or_else(|| home.join(".local/share"), PathBuf::from);
            fs::read_to_string(data.join("opencode/auth.json"))
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .is_some_and(|v| v.as_object().is_some_and(|o| !o.is_empty()))
                .then_some(true)
        }
        "antigravity" => home
            .join(".gemini/antigravity-cli/antigravity-oauth-token-unified")
            .is_file()
            .then_some(true),
        "grok" => grok_login(&probe(cli, &["whoami"])?.1),
        _ => None,
    }
}

/// `grok whoami` sai com sucesso mesmo sem conta: vale o texto.
fn grok_login(text: &str) -> Option<bool> {
    if text.contains("Not logged in") || text.contains("Not signed in") {
        Some(false)
    } else {
        text.contains("Logged in").then_some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        root: tempfile::TempDir,
        tools: Tools,
    }

    fn fake() -> Fake {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("agents");
        let url = format!("file://{}", root.path().display());
        let sources = Sources {
            github: url.clone(),
            claude: format!("{url}/claude"),
            npm: url.clone(),
            node: url.clone(),
            antigravity: url.clone(),
            grok: format!("{url}/grok"),
            protocol: "=file",
        };
        let path = vec![root.path().join("user"), dir.join("bin")];
        let tools = Tools::with_sources(dir, path, sources, Arc::new(|| {}));
        Fake { root, tools }
    }

    fn script(path: &Path, body: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        crate::compat::set_mode(path, 0o700).unwrap();
    }

    /// Publica um release do adaptador do Claude; `sha` troca a soma verdadeira.
    fn publish(fake: &Fake, version: &str, sha: Option<&str>) {
        let root = fake.root.path();
        let content = root.join("content");
        script(&content.join("claude"), &format!("echo {version}"));
        script(&content.join("claude-agent-acp"), "true");
        let asset = root.join(format!("{version}.tar.gz"));
        let status = Command::new("tar")
            .arg("-czf")
            .arg(&asset)
            .arg("-C")
            .arg(&content)
            .args(["claude", "claude-agent-acp"])
            .status()
            .unwrap();
        assert!(status.success());
        let sha = sha.map_or_else(|| sha256_of(&asset).unwrap(), str::to_owned);
        let latest = root.join("repos/agentclientprotocol/claude-agent-acp/releases/latest");
        fs::create_dir_all(latest.parent().unwrap()).unwrap();
        let json = serde_json::json!({
            "tag_name": format!("v{version}"),
            "assets": [{
                "name": "claude-agent-acp-linux-x64.tar.gz",
                "digest": format!("sha256:{sha}"),
                "browser_download_url": format!("file://{}", asset.display()),
            }],
        });
        fs::write(latest, json.to_string()).unwrap();
    }

    fn claude(fake: &Fake) -> AgentTool {
        fake.tools.list().remove(0)
    }

    fn wait(fake: &Fake) {
        let start = Instant::now();
        while claude(fake).busy {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "instalação presa"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn installs_verifies_and_updates_on_check() {
        let fake = fake();
        assert!(!claude(&fake).installed);
        publish(&fake, "1.0.0", None);
        fake.tools.install("claude").unwrap();
        wait(&fake);
        let tool = claude(&fake);
        assert!(tool.installed && tool.managed, "{:?}", tool.error);
        assert_eq!(tool.version.as_deref(), Some("1.0.0"));
        assert!(tool.login_command[0].ends_with("bin/claude"));

        publish(&fake, "1.1.0", None);
        fake.tools.check_now();
        wait(&fake);
        assert_eq!(claude(&fake).version.as_deref(), Some("1.1.0"));
        assert_eq!(
            probe_version(&fake.tools.bin().join("claude")).as_deref(),
            Some("1.1.0")
        );
    }

    #[test]
    fn installs_grok_from_its_feed() {
        let fake = fake();
        let feed = fake.root.path().join("grok");
        let binary = feed.join("agent-host-2.0.31-linux-x86_64");
        script(&binary, "echo 'grok 2.0.31 (abc) [unified]'");
        fs::write(feed.join("latest"), "2.0.31\n").unwrap();
        let sum = format!("{}  agent-host\n", sha256_of(&binary).unwrap());
        fs::write(binary.with_extension("31-linux-x86_64.sha256"), sum).unwrap();
        let grok = || {
            let mut all = fake.tools.list().into_iter();
            all.find(|t| t.id == "grok").unwrap()
        };
        fake.tools.install("grok").unwrap();
        let start = Instant::now();
        while grok().busy {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "instalação presa"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let tool = grok();
        assert!(tool.installed && tool.managed, "{:?}", tool.error);
        assert_eq!(tool.version.as_deref(), Some("2.0.31"));
        assert!(tool.login_command[0].ends_with("bin/grok"));
        assert_eq!(grok_login("Not logged in"), Some(false));
        assert_eq!(grok_login("✓ Logged in as a@b.com"), Some(true));
    }

    #[test]
    fn wrong_checksum_installs_nothing() {
        let fake = fake();
        publish(&fake, "1.0.0", Some(&"0".repeat(64)));
        fake.tools.install("claude").unwrap();
        wait(&fake);
        let tool = claude(&fake);
        assert!(!tool.installed && tool.error.is_some());
        assert!(!fake.tools.bin().join("claude").exists());
    }

    #[test]
    fn user_install_is_flagged_but_not_replaced() {
        let fake = fake();
        let user = fake.root.path().join("user");
        script(&user.join("claude"), "echo '1.0.0 (Claude Code)'");
        script(&user.join("claude-agent-acp"), "true");
        fs::create_dir_all(fake.root.path().join("claude")).unwrap();
        fs::write(fake.root.path().join("claude/latest"), "2.0.0").unwrap();
        fake.tools.check_now();
        let tool = claude(&fake);
        assert!(tool.installed && !tool.managed);
        assert_eq!(tool.version.as_deref(), Some("1.0.0"));
        assert_eq!(tool.update.as_deref(), Some("2.0.0"));
        assert!(!fake.tools.bin().exists());
    }

    /// Baixa de verdade (cerca de 1 GB): rodar com `--ignored` ao mudar uma receita.
    #[test]
    #[ignore = "baixa os agentes da internet"]
    fn real_downloads() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("agents");
        let tools = Tools::with_sources(
            dir.clone(),
            vec![dir.join("bin")],
            Sources::default(),
            Arc::new(|| {}),
        );
        let mut failed = Vec::new();
        for tool in &TOOLS {
            let result = tools
                .run_install(tool)
                .map_err(|e| format!("{e:#}"))
                .and_then(|()| {
                    let cli = tools.find(tool.cli).ok_or("sem CLI")?;
                    probe_version(&cli).ok_or_else(|| "sem versão".to_owned())
                });
            eprintln!("{}: {result:?}", tool.id);
            if result.is_err() || !tools.installed(tool) {
                failed.push(tool.id);
            }
        }
        assert!(failed.is_empty(), "{failed:?}");
    }

    #[test]
    fn versions() {
        assert_eq!(version_of("rust-v0.180.0").unwrap(), "0.180.0");
        assert_eq!(version_of("omp/19.9.1").unwrap(), "19.9.1");
        assert_eq!(version_of("codex-cli 0.180.0\n").unwrap(), "0.180.0");
        assert!(version_of("../..").is_err());
        assert!(newer("2.10.0", "2.9.9"));
        assert!(!newer("1.0.0", "1.0.0"));
    }
}
