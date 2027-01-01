//! Reconhece o `flux-app` instalado quando ele volta pelo socket público.
//!
//! O canal herdado (`--ui-fd`) só existe na criação do daemon. Se a janela fecha com um
//! agente trabalhando, o daemon continua e a janela seguinte precisa retomar o canal.
//! Em vez de aceitar o que o cliente declara, confere o processo na outra ponta.

#[cfg(unix)]
use std::path::{Path, PathBuf};

/// `true` só se `pid` executa o `flux-app` desta instalação, sem bibliotecas injetadas e
/// sem descender do próprio daemon (agentes, terminais e servidores MCP descendem).
#[cfg(unix)]
pub(crate) fn is_installed_app(pid: i32) -> bool {
    let Ok(daemon) = std::env::current_exe() else {
        return false;
    };
    let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) else {
        return false;
    };
    let exe = without_deleted_suffix(&exe);
    app_paths(&daemon).contains(&exe)
        && !has_injected_library(pid)
        && !descends_from(pid, std::process::id() as i32)
}

/// Ao lado do daemon (build local, AppImage) ou em `/usr/bin` com o daemon em
/// `/usr/lib/flux-ade` (pacote .deb).
#[cfg(unix)]
fn app_paths(daemon: &Path) -> Vec<PathBuf> {
    let Some(dir) = daemon.parent() else {
        return Vec::new();
    };
    let mut paths = vec![dir.join("flux-app")];
    if dir.ends_with("lib/flux-ade")
        && let Some(prefix) = dir.parent().and_then(Path::parent)
    {
        paths.push(prefix.join("bin/flux-app"));
    }
    paths
}

#[cfg(unix)]
/// O kernel acrescenta o sufixo quando uma atualização troca o binário em uso.
fn without_deleted_suffix(exe: &Path) -> PathBuf {
    let text = exe.to_string_lossy();
    PathBuf::from(text.strip_suffix(" (deleted)").unwrap_or(&text))
}

#[cfg(unix)]
fn has_injected_library(pid: i32) -> bool {
    let Ok(environ) = std::fs::read(format!("/proc/{pid}/environ")) else {
        return true;
    };
    environ
        .split(|b| *b == 0)
        .any(|var| var.starts_with(b"LD_PRELOAD=") || var.starts_with(b"LD_AUDIT="))
}

#[cfg(unix)]
/// Falha de leitura conta como descendente: na dúvida, não concede.
pub(crate) fn descends_from(mut pid: i32, ancestor: i32) -> bool {
    while pid > 1 {
        if pid == ancestor {
            return true;
        }
        let parent = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            // O nome do processo pode conter espaços e parênteses.
            .and_then(|stat| {
                stat.rsplit_once(')')?
                    .1
                    .split_whitespace()
                    .nth(1)?
                    .parse()
                    .ok()
            });
        match parent {
            Some(parent) => pid = parent,
            None => return true,
        }
    }
    false
}

#[cfg(windows)]
pub(crate) use windows::{descends_from, is_installed_app, peer_pid};

#[cfg(windows)]
mod windows;

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn app_is_looked_up_only_inside_the_installation() {
        assert_eq!(
            app_paths(Path::new("/usr/lib/flux-ade/flux-daemon (deleted)")),
            [
                PathBuf::from("/usr/lib/flux-ade/flux-app"),
                PathBuf::from("/usr/bin/flux-app")
            ]
        );
        assert_eq!(
            app_paths(Path::new("/src/target/debug/flux-daemon")),
            [PathBuf::from("/src/target/debug/flux-app")]
        );
        assert_eq!(
            without_deleted_suffix(Path::new("/usr/bin/flux-app (deleted)")),
            PathBuf::from("/usr/bin/flux-app")
        );
    }

    #[test]
    fn children_of_a_process_are_its_descendants() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let (me, pid) = (std::process::id() as i32, child.id() as i32);
        assert!(descends_from(pid, me));
        assert!(!descends_from(me, pid));
        let _ = child.kill();
        let _ = child.wait();
    }
}
