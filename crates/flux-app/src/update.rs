//! Atualizações pelo GitHub Releases: verificar, baixar, instalar o `.deb` e reiniciar.

use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use flux_protocol::{tr, trf};
use gpui_kit::{AsyncApp, Context};
use serde::Deserialize;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const API: &str = "https://api.github.com/repos/GuilhermeFelix95/flux/releases?per_page=30";
/// Só aceitamos baixar daqui.
const DOWNLOADS: &str = "https://github.com/GuilhermeFelix95/flux/releases/download/";
const INSTALLED_APP: &str = "/usr/bin/flux-app";
/// Chave pública Ed25519 das releases, em base64. Vazia enquanto `scripts/release-key.sh` não for rodado;
/// preenchida, o app só instala pacote assinado.
const RELEASE_KEY: &str = include_str!("../../../packaging/release-key.pub");

#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    pub name: String,
    pub url: String,
    pub sha_url: String,
    /// Presente quando este app exige assinatura.
    pub sig_url: Option<String>,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub prerelease: bool,
    /// `dd/mm/aaaa`.
    pub date: String,
    pub notes: String,
    pub page: String,
    /// `None` quando a release não tem `.deb` amd64 com `.sha256` (e `.sig`, se a assinatura é exigida).
    pub package: Option<Package>,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    published_at: Option<String>,
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

/// `0.0.2-beta` → números e sufixo de pré-release.
fn split_version(version: &str) -> ([u64; 3], Option<&str>) {
    let version = version.trim_start_matches('v');
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let mut numbers = [0; 3];
    for (slot, part) in numbers.iter_mut().zip(core.split('.')) {
        *slot = part.parse().unwrap_or(0);
    }
    (numbers, pre)
}

pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let ((core_a, pre_a), (core_b, pre_b)) = (split_version(a), split_version(b));
    core_a.cmp(&core_b).then_with(|| match (pre_a, pre_b) {
        (None, None) => Ordering::Equal,
        // A versão final vem depois das pré-releases dela.
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => {
            let key = |part: &str| (part.parse::<u64>().ok(), part.to_owned());
            a.split('.').map(key).cmp(b.split('.').map(key))
        }
    })
}

/// Releases publicadas, da versão mais nova para a mais antiga.
pub fn parse_releases(json: &[u8]) -> Result<Vec<Release>, serde_json::Error> {
    parse_signed_releases(json, !RELEASE_KEY.trim().is_empty())
}

fn parse_signed_releases(json: &[u8], signed: bool) -> Result<Vec<Release>, serde_json::Error> {
    let mut list: Vec<Release> = serde_json::from_slice::<Vec<ApiRelease>>(json)?
        .into_iter()
        .filter(|release| !release.draft)
        .map(|release| {
            let trusted = |asset: &&ApiAsset| {
                asset.browser_download_url.starts_with(DOWNLOADS) && !asset.name.contains('/')
            };
            let package = release
                .assets
                .iter()
                .filter(trusted)
                .find(|a| a.name.starts_with("flux-ade_") && a.name.ends_with("_amd64.deb"))
                .and_then(|deb| {
                    let companion = |extension: &str| {
                        let name = format!("{}.{extension}", deb.name);
                        release
                            .assets
                            .iter()
                            .filter(trusted)
                            .find(|a| a.name == name)
                            .map(|a| a.browser_download_url.clone())
                    };
                    let sig_url = match signed {
                        true => Some(companion("sig")?),
                        false => None,
                    };
                    Some(Package {
                        name: deb.name.clone(),
                        url: deb.browser_download_url.clone(),
                        sha_url: companion("sha256")?,
                        sig_url,
                        size: deb.size,
                    })
                });
            let date = release
                .published_at
                .as_deref()
                .and_then(|at| at.get(..10))
                .map(|day| day.rsplit('-').collect::<Vec<_>>().join("/"))
                .unwrap_or_default();
            Release {
                version: release.tag_name.trim_start_matches('v').to_owned(),
                prerelease: release.prerelease,
                date,
                notes: release.body.unwrap_or_default(),
                page: release.html_url,
                package,
            }
        })
        .collect();
    list.sort_by(|a, b| compare_versions(&b.version, &a.version));
    Ok(list)
}

impl Release {
    /// Só o canal beta a recebe: marcada como pré-release no GitHub ou com sufixo na versão.
    pub fn is_beta(&self) -> bool {
        self.prerelease || self.version.contains('-')
    }
}

/// Canal de quem nunca escolheu: o mesmo do app que está rodando.
pub fn default_beta() -> bool {
    CURRENT.contains('-')
}

/// A release instalável mais nova que `current` no canal (o beta recebe também as estáveis).
/// Nunca volta a uma versão anterior.
pub fn newer<'a>(releases: &'a [Release], current: &str, beta: bool) -> Option<&'a Release> {
    releases.iter().find(|r| {
        (beta || !r.is_beta())
            && r.package.is_some()
            && compare_versions(&r.version, current).is_gt()
    })
}

fn curl() -> Command {
    let mut command = Command::new("curl");
    command.args(["-fsSL", "--proto", "=https", "--connect-timeout", "10"]);
    command.args(["-A", "flux-app"]);
    command
}

fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let output = curl()
        .args(["--max-time", "30", url])
        .output()
        .map_err(|error| {
            trf!(
                "Não foi possível executar o curl: {}",
                "Could not run curl: {}",
                error
            )
        })?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    Err(match output.status.code() {
        Some(22) => tr!(
            "O GitHub recusou o pedido. Tente de novo mais tarde.",
            "GitHub refused the request. Try again later."
        )
        .into(),
        _ => tr!("Sem conexão com o GitHub.", "No connection to GitHub.").into(),
    })
}

/// Confere o SHA-256 do arquivo baixado contra o publicado na release.
fn verify(file: &Path, sha_url: &str) -> Result<(), String> {
    let published = fetch(sha_url)?;
    let published = String::from_utf8_lossy(&published);
    let expected = published.split_whitespace().next().unwrap_or_default();
    let output = Command::new("sha256sum")
        .arg(file)
        .output()
        .map_err(|error| {
            trf!(
                "Não foi possível executar o sha256sum: {}",
                "Could not run sha256sum: {}",
                error
            )
        })?;
    let actual = String::from_utf8_lossy(&output.stdout);
    if output.status.success()
        && expected.len() == 64
        && actual.split_whitespace().next() == Some(expected)
    {
        Ok(())
    } else {
        Err(tr!(
            "O arquivo baixado não confere com o SHA-256 da release.",
            "The downloaded file does not match the release's SHA-256."
        )
        .into())
    }
}

/// Confere que o pacote foi assinado com a chave das releases.
fn verify_signature(file: &Path, signature: &[u8], key: &str) -> Result<(), String> {
    use base64::Engine as _;
    let wrong = || {
        tr!(
            "A assinatura do pacote não confere.",
            "The package signature does not match."
        )
        .to_owned()
    };
    let key = base64::engine::general_purpose::STANDARD
        .decode(key.trim())
        .ok()
        .and_then(|key| ed25519_compact::PublicKey::from_slice(&key).ok())
        .ok_or_else(wrong)?;
    let signature = ed25519_compact::Signature::from_slice(signature).map_err(|_| wrong())?;
    let data = std::fs::read(file).map_err(|_| wrong())?;
    key.verify(data, &signature).map_err(|_| wrong())
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(std::env::temp_dir, PathBuf::from)
}

fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map_or_else(|| home().join(".cache"), PathBuf::from)
        .join("flux/updates")
}

fn downloads_dir() -> PathBuf {
    Command::new("xdg-user-dir")
        .arg("DOWNLOAD")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()))
        .filter(|dir| dir.is_absolute() && *dir != home())
        .unwrap_or_else(|| home().join("Downloads"))
}

/// Espera o processo sem travar a interface; `None` se `keep_going` desistir.
async fn wait(
    mut child: Child,
    cx: &mut AsyncApp,
    mut keep_going: impl FnMut(&mut AsyncApp) -> bool,
) -> Option<Option<i32>> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.code()),
            Ok(None) => {}
            Err(_) => return Some(None),
        }
        cx.background_executor()
            .timer(Duration::from_millis(200))
            .await;
        if !keep_going(cx) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Task {
    Idle,
    Downloading {
        version: String,
        percent: u8,
    },
    Installing,
    /// Pacote instalado; falta reiniciar.
    Installed {
        version: String,
    },
    Saved(PathBuf),
    Failed(String),
}

pub struct Updater {
    pub releases: Vec<Release>,
    /// Receber também as versões beta.
    pub beta: bool,
    pub checking: bool,
    pub checked_at: Option<Instant>,
    pub check_error: Option<String>,
    pub task: Task,
    /// Aviso da verificação feita ao abrir o app.
    pub notice: bool,
    /// Só a instalação do pacote pode se atualizar; builds do repositório não.
    pub can_install: bool,
    /// Descarta o resultado de um download cancelado.
    generation: u64,
}

impl Updater {
    pub fn new(beta: bool) -> Self {
        let installed = std::env::current_exe().is_ok_and(|exe| exe == Path::new(INSTALLED_APP));
        Self {
            releases: Vec::new(),
            beta,
            checking: false,
            checked_at: None,
            check_error: None,
            task: Task::Idle,
            notice: false,
            can_install: installed && cfg!(all(target_os = "linux", target_arch = "x86_64")),
            generation: 0,
        }
    }

    pub fn available(&self) -> Option<&Release> {
        newer(&self.releases, CURRENT, self.beta)
    }

    pub fn busy(&self) -> bool {
        matches!(self.task, Task::Downloading { .. } | Task::Installing)
    }

    /// `silent` é a verificação ao abrir: falha não aparece e versão nova vira aviso.
    pub fn check(&mut self, silent: bool, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        self.checking = true;
        self.check_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async {
                    fetch(API).and_then(|body| {
                        parse_releases(&body).map_err(|_| {
                            tr!(
                                "Resposta inesperada do GitHub.",
                                "Unexpected response from GitHub."
                            )
                            .into()
                        })
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.checking = false;
                match result {
                    Ok(releases) => {
                        this.releases = releases;
                        this.checked_at = Some(Instant::now());
                        this.notice = silent && this.available().is_some();
                    }
                    Err(error) => this.check_error = (!silent).then_some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if matches!(self.task, Task::Downloading { .. }) {
            self.generation += 1;
            self.task = Task::Idle;
            cx.notify();
        }
    }

    /// Baixa e confere o pacote. Com `install`, instala em seguida pedindo a senha.
    pub fn download(&mut self, version: &str, install: bool, cx: &mut Context<Self>) {
        if self.busy() || (install && !self.can_install) {
            return;
        }
        let Some(package) = self
            .releases
            .iter()
            .find(|r| r.version == version)
            .and_then(|r| r.package.clone())
        else {
            return;
        };
        let version = version.to_owned();
        self.generation += 1;
        let generation = self.generation;
        self.notice = false;
        self.task = Task::Downloading {
            version: version.clone(),
            percent: 0,
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let dir = if install {
                cache_dir()
            } else {
                downloads_dir()
            };
            let file = dir.join(&package.name);
            let partial = dir.join(format!("{}.part", package.name));
            let child = std::fs::create_dir_all(&dir).and_then(|()| {
                curl()
                    .args(["--max-time", "900", "-o"])
                    .arg(&partial)
                    .arg(&package.url)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
            });
            let result = match child {
                Err(error) => Err(trf!(
                    "Não foi possível baixar: {}",
                    "Could not download: {}",
                    error
                )),
                Ok(child) => {
                    let code = wait(child, cx, |cx| {
                        let got = std::fs::metadata(&partial).map_or(0, |meta| meta.len());
                        let percent = (got * 100 / package.size.max(1)).min(100) as u8;
                        this.update(cx, |this, cx| {
                            if this.generation != generation {
                                return false;
                            }
                            this.task = Task::Downloading {
                                version: version.clone(),
                                percent,
                            };
                            cx.notify();
                            true
                        })
                        .unwrap_or(false)
                    })
                    .await;
                    match code {
                        None => {
                            let _ = std::fs::remove_file(&partial);
                            return;
                        }
                        Some(Some(0)) => {
                            let (partial, file, sha, sig) = (
                                partial.clone(),
                                file.clone(),
                                package.sha_url.clone(),
                                package.sig_url.clone(),
                            );
                            cx.background_executor()
                                .spawn(async move {
                                    verify(&partial, &sha)?;
                                    if let Some(sig) = sig {
                                        verify_signature(&partial, &fetch(&sig)?, RELEASE_KEY)?;
                                    }
                                    std::fs::rename(&partial, &file).map_err(|error| {
                                        trf!(
                                            "Não foi possível salvar: {}",
                                            "Could not save: {}",
                                            error
                                        )
                                    })
                                })
                                .await
                        }
                        Some(_) => Err(tr!("O download falhou.", "The download failed.").into()),
                    }
                }
            };
            if result.is_err() {
                let _ = std::fs::remove_file(&partial);
            }
            let current = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return false;
                }
                this.task = match &result {
                    Err(error) => Task::Failed(error.clone()),
                    Ok(()) if install => Task::Installing,
                    Ok(()) => Task::Saved(file.clone()),
                };
                cx.notify();
                true
            });
            if !install || result.is_err() || !current.unwrap_or(false) {
                return;
            }
            let child = Command::new("pkexec")
                .args(["apt-get", "install", "-y"])
                .arg(&file)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            let task = match child {
                Err(error) => Task::Failed(trf!(
                    "Não foi possível instalar: {}",
                    "Could not install: {}",
                    error
                )),
                Ok(child) => match wait(child, cx, |_| true).await.flatten() {
                    Some(0) => Task::Installed { version },
                    // pkexec: autorização recusada ou janela de senha fechada.
                    Some(126 | 127) => Task::Failed(
                        tr!(
                            "Instalação não autorizada. Nada mudou.",
                            "Installation not authorized. Nothing changed."
                        )
                        .into(),
                    ),
                    _ => Task::Failed(trf!(
                        "A instalação falhou. Tente no terminal: sudo apt install {}",
                        "Installation failed. Try in a terminal: sudo apt install {}",
                        file.display()
                    )),
                },
            };
            let _ = this.update(cx, |this, cx| {
                this.task = task;
                cx.notify();
            });
        })
        .detach();
    }
}

/// Parar o daemon só depois de o app sair evita que ele o religue. A CLI fica em
/// `/usr/bin/flux-ade`: o pacote não instala `/usr/bin/flux` (colide com o FluxCD).
const RELAUNCH_SCRIPT: &str = r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done
/usr/bin/flux-ade daemon stop
exec /usr/bin/flux-app"#;

/// Deixa um processo à espera deste app fechar para parar o daemon antigo e abrir o novo.
pub fn spawn_relaunch() -> std::io::Result<()> {
    Command::new("setsid")
        .args([
            "sh",
            "-c",
            RELAUNCH_SCRIPT,
            "sh",
            &std::process::id().to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> serde_json::Value {
        serde_json::json!({"name": name, "size": 10, "browser_download_url": format!("{DOWNLOADS}t/{name}")})
    }

    fn release(tag: &str, draft: bool, assets: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag, "draft": draft, "prerelease": true,
            "published_at": "2026-12-30T03:25:09Z", "body": null,
            "html_url": "https://github.com/x", "assets": assets,
        })
    }

    #[test]
    fn versions_order_pre_releases_before_the_final_one() {
        assert!(compare_versions("0.0.10-beta", "0.0.9-beta").is_gt());
        assert!(compare_versions("0.0.2", "0.0.2-beta").is_gt());
        assert!(compare_versions("v0.0.2-beta", "0.0.2-beta").is_eq());
        assert!(compare_versions("0.1.0-beta", "0.0.9").is_gt());
    }

    #[test]
    fn offers_only_a_newer_release_with_package_and_checksum() {
        let deb = "flux-ade_0.0.3.beta_amd64.deb";
        let body = serde_json::json!([
            release("v0.0.2-beta", false, vec![]),
            release(
                "v0.0.9-beta",
                true,
                vec![asset(deb), asset(&format!("{deb}.sha256"))]
            ),
            release("v0.0.4-beta", false, vec![asset(deb)]),
            release(
                "v0.0.3-beta",
                false,
                vec![asset(deb), asset(&format!("{deb}.sha256"))]
            ),
        ]);
        let list = parse_releases(body.to_string().as_bytes()).unwrap();
        let versions: Vec<_> = list.iter().map(|r| r.version.as_str()).collect();
        assert_eq!(versions, ["0.0.4-beta", "0.0.3-beta", "0.0.2-beta"]);
        assert_eq!(
            newer(&list, "0.0.2-beta", true).unwrap().version,
            "0.0.3-beta"
        );
        assert_eq!(list[1].date, "30/12/2026");
        assert!(newer(&list, "0.0.3-beta", true).is_none());
        // As daqui são todas beta: o canal estável não as oferece.
        assert!(newer(&list, "0.0.2-beta", false).is_none());
    }

    #[test]
    fn each_channel_gets_its_own_releases_and_never_goes_back() {
        let with = |version: &str, prerelease: bool| {
            let deb = format!("flux-ade_{version}_amd64.deb");
            let mut value = release(
                &format!("v{version}"),
                false,
                vec![asset(&deb), asset(&format!("{deb}.sha256"))],
            );
            value["prerelease"] = prerelease.into();
            value
        };
        let body = serde_json::json!([with("1.1.0-beta.1", true), with("1.0.0", false)]);
        let list = parse_releases(body.to_string().as_bytes()).unwrap();
        let next = |current, beta| newer(&list, current, beta).map(|r| r.version.as_str());
        assert_eq!(next("0.0.11-beta", false), Some("1.0.0"));
        assert_eq!(next("1.0.0", false), None);
        assert_eq!(next("1.0.0", true), Some("1.1.0-beta.1"));
        assert_eq!(next("1.1.0-beta.1", false), None);
    }

    #[test]
    fn ignores_assets_outside_the_repository() {
        let mut foreign = asset("flux-ade_0.0.3_amd64.deb");
        foreign["browser_download_url"] = "https://example.com/flux.deb".into();
        let body = serde_json::json!([release(
            "v0.0.3",
            false,
            vec![foreign, asset("flux-ade_0.0.3_amd64.deb.sha256")]
        )]);
        assert!(
            parse_releases(body.to_string().as_bytes()).unwrap()[0]
                .package
                .is_none()
        );
    }

    #[test]
    fn a_signed_app_offers_only_signed_packages() {
        let deb = "flux-ade_0.0.3_amd64.deb";
        let mut assets = vec![asset(deb), asset(&format!("{deb}.sha256"))];
        let parse = |assets: &[serde_json::Value]| {
            let body = serde_json::json!([release("v0.0.3", false, assets.to_vec())]);
            parse_signed_releases(body.to_string().as_bytes(), true).unwrap()[0]
                .package
                .clone()
        };
        assert!(parse(&assets).is_none());
        assets.push(asset(&format!("{deb}.sig")));
        assert!(parse(&assets).unwrap().sig_url.unwrap().ends_with(".sig"));
    }

    #[test]
    fn a_signature_made_by_openssl_is_checked() {
        use base64::Engine as _;
        // Gerados com `openssl pkeyutl -sign -rawin`, o mesmo comando do release.yml.
        const KEY: &str = "psh+c/bSeu5lwvvm4Uqsl3/iz7h33FVPFYE2a4M1fck=";
        const SIGNATURE: &str = "KkAM9WHSw1YNq+ccOG8HGZjZaqte4K8anW6jY/VM7c6fH77iLuULh11k6a2o6fCORfTD82A/5nu4xXvYRcF7Cg==";
        let signature = base64::engine::general_purpose::STANDARD
            .decode(SIGNATURE)
            .unwrap();
        let file = std::env::temp_dir().join(format!("flux-assinatura-{}", std::process::id()));
        std::fs::write(&file, "pacote de teste").unwrap();
        let genuine = verify_signature(&file, &signature, KEY);
        std::fs::write(&file, "pacote trocado").unwrap();
        let swapped = verify_signature(&file, &signature, KEY);
        std::fs::remove_file(&file).unwrap();
        genuine.unwrap();
        assert!(swapped.is_err());
    }

    #[test]
    fn relaunch_stops_the_daemon_through_the_installed_cli() {
        assert!(RELAUNCH_SCRIPT.contains("/usr/bin/flux-ade daemon stop\n"));
        assert!(!RELAUNCH_SCRIPT.contains("/usr/bin/flux daemon stop"));
        assert!(RELAUNCH_SCRIPT.ends_with("exec /usr/bin/flux-app"));
    }

    #[test]
    #[ignore = "usa a rede: baixa o pacote publicado no GitHub"]
    fn published_package_downloads_and_verifies() {
        let releases = parse_releases(&fetch(API).unwrap()).unwrap();
        let package = releases.iter().find_map(|r| r.package.clone()).unwrap();
        let file = std::env::temp_dir().join(format!("flux-teste-{}", std::process::id()));
        std::fs::write(&file, fetch(&package.url).unwrap()).unwrap();
        let result = verify(&file, &package.sha_url);
        std::fs::remove_file(&file).unwrap();
        result.unwrap();
    }
}
