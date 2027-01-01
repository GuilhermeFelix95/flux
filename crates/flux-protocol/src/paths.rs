use std::{env, path::PathBuf};

/// Diretório privado do usuário onde ficam socket e lock.
pub fn runtime_dir() -> Option<PathBuf> {
    let absolute = |name: &str| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    if cfg!(windows) {
        return absolute("LOCALAPPDATA").map(|dir| dir.join("flux").join("run"));
    }
    if let Some(dir) = absolute("XDG_RUNTIME_DIR") {
        return Some(dir.join("flux"));
    }
    let home = absolute("HOME")?;
    Some(if cfg!(target_os = "macos") {
        home.join("Library/Application Support/flux/run")
    } else {
        home.join(".local/share/flux/run")
    })
}

pub fn socket_path() -> Option<PathBuf> {
    runtime_dir().map(|dir| dir.join("daemon.sock"))
}
