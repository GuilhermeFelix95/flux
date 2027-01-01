//! Abrir um app pelo nome, sem caçar ícone na tela.

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use anyhow::Context;
use anyhow::Result;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::PathBuf;

/// Um app instalado: como o sistema o chama e como reconhecê-lo se já estiver aberto.
pub struct App {
    pub title: String,
    ids: Vec<String>,
    #[cfg(target_os = "linux")]
    entry: PathBuf,
    #[cfg(target_os = "macos")]
    bundle: PathBuf,
}

impl App {
    /// `name` é o nome que o app anuncia na acessibilidade.
    pub fn is(&self, name: &str) -> bool {
        self.ids.iter().any(|id| id.eq_ignore_ascii_case(name))
    }

    #[cfg(target_os = "linux")]
    pub fn launch(&self) -> Result<()> {
        launch(&self.entry)
    }

    #[cfg(windows)]
    pub fn launch(&self) -> Result<()> {
        let status = std::process::Command::new("cmd")
            .args(["/c", "start", "", &self.title])
            .status()
            .context("não foi possível abrir o app")?;
        anyhow::ensure!(
            status.success(),
            "nenhum app instalado se chama {:?}",
            self.title
        );
        Ok(())
    }

    /// `open` traz para a frente o app que já está aberto, sem criar outra janela.
    #[cfg(target_os = "macos")]
    pub fn launch(&self) -> Result<()> {
        let status = std::process::Command::new("open")
            .arg(&self.bundle)
            .status()
            .context("não foi possível abrir o app")?;
        anyhow::ensure!(status.success(), "não foi possível abrir {:?}", self.title);
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn running(&self) -> bool {
        let inside = format!("{}/Contents/MacOS/", self.bundle.display());
        std::process::Command::new("ps")
            .args(["-axo", "comm="])
            .output()
            .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains(&inside))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    pub fn launch(&self) -> Result<()> {
        anyhow::bail!("sem suporte")
    }
}

#[cfg(target_os = "linux")]
pub fn find_app(name: &str) -> Result<App> {
    let folders = folders();
    let wanted = default_browser(name).unwrap_or_else(|| name.to_owned());
    let Some((title, entry)) = find(&wanted, &folders, &translated) else {
        anyhow::bail!(
            "nenhum app instalado se chama {name:?}. Instalados: {}",
            installed(&folders, &translated).join(", ")
        );
    };
    // O app se anuncia pelo nome do programa ou pelo nome do atalho.
    let program = std::fs::read_to_string(&entry)?.lines().find_map(|line| {
        let command = line.strip_prefix("Exec=")?.split_whitespace().next()?;
        let file = std::path::Path::new(command.trim_matches('"')).file_name()?;
        Some(file.to_string_lossy().into_owned())
    });
    let stem = entry.file_stem().map(|s| s.to_string_lossy().into_owned());
    let ids = program
        .into_iter()
        .chain(stem)
        .chain([title.clone()])
        .collect();
    Ok(App { title, ids, entry })
}

#[cfg(target_os = "macos")]
pub fn find_app(name: &str) -> Result<App> {
    let home = std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications"));
    let folders: Vec<PathBuf> = [
        "/Applications",
        "/System/Applications",
        "/System/Applications/Utilities",
    ]
    .into_iter()
    .map(PathBuf::from)
    .chain(home)
    .collect();
    let mut apps = bundles(&folders);
    // O resto desta pasta são auxiliares do sistema; só o Finder interessa.
    apps.push((
        "Finder".into(),
        "/System/Library/CoreServices/Finder.app".into(),
    ));
    let Some((title, bundle)) = find_bundle(name, &apps) else {
        let mut names: Vec<&str> = apps.iter().map(|(name, _)| name.as_str()).collect();
        names.sort_unstable();
        anyhow::bail!(
            "nenhum app instalado se chama {name:?}. Instalados: {}",
            names.join(", ")
        );
    };
    let ids = vec![title.clone(), name.trim().to_owned()];
    Ok(App { title, ids, bundle })
}

/// Cada `.app` das pastas, pelo nome do arquivo.
#[cfg(target_os = "macos")]
fn bundles(folders: &[PathBuf]) -> Vec<(String, PathBuf)> {
    folders
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flat_map(|files| files.flatten().map(|file| file.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "app"))
        .filter_map(|path| Some((path.file_stem()?.to_str()?.to_owned(), path)))
        .collect()
}

/// Os apps do sistema têm o arquivo em inglês; o usuário os chama em português.
#[cfg(target_os = "macos")]
fn system_name(name: &str) -> &str {
    match name {
        "calculadora" => "calculator",
        "editor de texto" | "bloco de notas" => "textedit",
        "navegador" | "browser" | "navegador web" | "web browser" => "safari",
        "arquivos" | "gerenciador de arquivos" => "finder",
        "configurações" | "ajustes" | "ajustes do sistema" => "system settings",
        "notas" => "notes",
        "calendário" => "calendar",
        "pré-visualização" => "preview",
        "fotos" => "photos",
        "lembretes" => "reminders",
        "mensagens" => "messages",
        "música" => "music",
        other => other,
    }
}

/// Nome igual vale mais que parecido.
#[cfg(target_os = "macos")]
fn find_bundle(wanted: &str, apps: &[(String, PathBuf)]) -> Option<(String, PathBuf)> {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let exact = |wanted: &str| apps.iter().find(|(name, _)| name.to_lowercase() == wanted);
    exact(&wanted)
        .or_else(|| exact(system_name(&wanted)))
        .or_else(|| {
            apps.iter()
                .find(|(name, _)| name.to_lowercase().contains(&wanted))
        })
        .cloned()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn find_app(name: &str) -> Result<App> {
    let clean = !name.contains(['&', '|', '<', '>', '^', '"', '%']);
    anyhow::ensure!(clean, "nome de app inválido");
    Ok(App {
        title: name.to_owned(),
        ids: vec![name.to_owned()],
    })
}

#[cfg(target_os = "linux")]
fn launch(entry: &std::path::Path) -> Result<()> {
    let content = std::fs::read_to_string(entry)?;
    // `gio launch` sai antes de o pedido D-Bus chegar: o serviço sobe sem janela.
    if content.lines().any(|line| line == "DBusActivatable=true")
        && let Some(id) = entry.file_stem().and_then(|stem| stem.to_str())
    {
        let object = format!("/{}", id.replace('.', "/").replace('-', "_"));
        let asked = std::process::Command::new("gdbus")
            .args(["call", "--session", "--dest", id, "--object-path", &object])
            .args(["--method", "org.freedesktop.Application.Activate", "{}"])
            .output();
        if asked.is_ok_and(|output| output.status.success()) {
            return Ok(());
        }
    }
    let mut child = std::process::Command::new("gio")
        .arg("launch")
        .arg(entry)
        // O que o app escrever não pode se misturar com a saída do daemon.
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("não foi possível abrir o app")?;
    // `gio launch` sai logo; recolhe o processo sem segurar a ação.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// "Navegador" é o navegador padrão do usuário, qualquer que seja o nome dele.
#[cfg(target_os = "linux")]
fn default_browser(name: &str) -> Option<String> {
    let generic = ["navegador", "browser", "navegador web", "web browser"];
    if !generic.contains(&name.trim().to_lowercase().as_str()) {
        return None;
    }
    let output = std::process::Command::new("xdg-settings")
        .args(["get", "default-web-browser"])
        .output()
        .ok()?;
    let entry = String::from_utf8(output.stdout).ok()?;
    entry.trim().strip_suffix(".desktop").map(str::to_owned)
}

#[cfg(target_os = "linux")]
fn folders() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let shared =
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    home.into_iter()
        .map(|home| home.join(".local/share"))
        .chain(shared.split(':').map(PathBuf::from))
        .chain(["/var/lib/flatpak/exports/share", "/var/lib/snapd/desktop"].map(PathBuf::from))
        .map(|dir| dir.join("applications"))
        .collect()
}

/// O Ubuntu tira as traduções dos atalhos e as guarda no gettext.
#[cfg(target_os = "linux")]
fn translated(domain: &str, name: &str) -> Option<String> {
    let output = std::process::Command::new("gettext")
        .args(["-d", domain, name])
        .output()
        .ok()?;
    String::from_utf8(output.stdout).ok()
}

/// Cada atalho visível: nome exibido, todos os nomes aceitos e o arquivo.
#[cfg(target_os = "linux")]
fn entries(
    folders: &[PathBuf],
    translate: &dyn Fn(&str, &str) -> Option<String>,
) -> Vec<(String, Vec<String>, PathBuf)> {
    let mut found = Vec::new();
    for folder in folders {
        let Ok(files) = std::fs::read_dir(folder) else {
            continue;
        };
        for path in files.flatten().map(|file| file.path()) {
            if path.extension().is_none_or(|ext| ext != "desktop") {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let main = content
                .split("\n[Desktop Action")
                .next()
                .unwrap_or_default();
            if main.lines().any(|line| line == "NoDisplay=true") {
                continue;
            }
            let mut names: Vec<String> = main
                .lines()
                .filter(|line| {
                    ["Name=", "Name[", "GenericName=", "GenericName["]
                        .iter()
                        .any(|key| line.starts_with(key))
                })
                .filter_map(|line| Some(line.split_once('=')?.1.to_owned()))
                .collect();
            let shown = main
                .lines()
                .find_map(|line| line.strip_prefix("Name="))
                .unwrap_or_default()
                .to_owned();
            let domain = main.lines().find_map(|line| {
                line.strip_prefix("X-Ubuntu-Gettext-Domain=")
                    .or_else(|| line.strip_prefix("X-GNOME-Gettext-Domain="))
            });
            let local = domain.and_then(|domain| translate(domain, &shown));
            let title = local.clone().unwrap_or_else(|| shown.clone());
            names.extend(local);
            names.extend(
                path.file_stem()
                    .and_then(|stem| stem.to_str())
                    .map(str::to_owned),
            );
            found.push((title, names, path));
        }
    }
    found
}

#[cfg(target_os = "linux")]
fn installed(folders: &[PathBuf], translate: &dyn Fn(&str, &str) -> Option<String>) -> Vec<String> {
    let mut titles: Vec<String> = entries(folders, translate)
        .into_iter()
        .map(|(title, ..)| title)
        .collect();
    titles.sort();
    titles.dedup();
    titles.truncate(80);
    titles
}

/// Nome igual vale mais que parecido.
#[cfg(target_os = "linux")]
fn find(
    wanted: &str,
    folders: &[PathBuf],
    translate: &dyn Fn(&str, &str) -> Option<String>,
) -> Option<(String, PathBuf)> {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let all = entries(folders, translate);
    let is = |name: &String| name.to_lowercase() == wanted;
    let has = |name: &String| name.to_lowercase().contains(&wanted);
    all.iter()
        .find(|(_, names, _)| names.iter().any(is))
        .or_else(|| all.iter().find(|(_, names, _)| names.iter().any(has)))
        .map(|(title, _, path)| (title.clone(), path.clone()))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_found_by_its_translated_name_before_a_partial_one() {
        let dir = std::env::temp_dir().join(format!("flux-launch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |file: &str, body: &str| std::fs::write(dir.join(file), body).unwrap();
        write(
            "sci.desktop",
            "[Desktop Entry]\nName=Calculadora Científica\n",
        );
        write(
            "org.gnome.Calculator.desktop",
            "[Desktop Entry]\nName=Calculator\nName[pt_BR]=Calculadora\n",
        );
        write(
            "hidden.desktop",
            "[Desktop Entry]\nName=Oculto\nNoDisplay=true\n",
        );
        let folders = [dir.clone()];
        let none = |_: &str, _: &str| None;
        assert_eq!(
            find("calculadora", &folders, &none).unwrap().0,
            "Calculator"
        );
        assert!(find("oculto", &folders, &none).is_none());
        assert!(find("  ", &folders, &none).is_none());
        write(
            "files.desktop",
            "[Desktop Entry]\nName=Files\nX-Ubuntu-Gettext-Domain=nautilus\n",
        );
        let pt = |domain: &str, name: &str| {
            (domain == "nautilus" && name == "Files").then(|| "Arquivos".into())
        };
        assert_eq!(find("arquivos", &folders, &pt).unwrap().0, "Arquivos");
        assert!(installed(&folders, &pt).contains(&"Arquivos".to_owned()));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;

    #[test]
    fn system_apps_are_found_by_their_portuguese_names() {
        assert_eq!(find_app("Calculadora").unwrap().title, "Calculator");
        assert_eq!(find_app("editor de texto").unwrap().title, "TextEdit");
        assert!(find_app("não existe mesmo").is_err());
        assert_eq!(system_name("navegador"), "safari");
    }
}
