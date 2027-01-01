//! Diferenças de sistema operacional usadas por mais de um crate.

/// No Windows não há `HOME`; o resto do código o usa como pasta do usuário.
/// Chamar no começo do `main`, antes de criar threads.
pub fn init_env() {
    #[cfg(windows)]
    if std::env::var_os("HOME").is_none()
        && let Some(profile) = std::env::var_os("USERPROFILE")
    {
        // SAFETY: chamado antes de existir outra thread.
        unsafe { std::env::set_var("HOME", profile) };
    }
}

/// Não abre janela de console para o processo filho.
#[cfg(windows)]
pub fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

/// Encerra o processo e todos os descendentes.
#[cfg(windows)]
pub fn kill_tree(pid: u32) {
    let mut command = std::process::Command::new("taskkill");
    command
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    hide_console(&mut command);
    let _ = command.status();
}

/// Caminho completo de um programa: no Windows as CLIs do npm são `.cmd`, que o
/// `Command` não encontra só pelo nome.
pub fn program(name: &str) -> std::path::PathBuf {
    #[cfg(windows)]
    if !name.contains(['/', '\\'])
        && std::path::Path::new(name).extension().is_none()
        && let Some(path) = std::env::var_os("PATH")
    {
        for dir in std::env::split_paths(&path) {
            for extension in ["exe", "cmd", "bat"] {
                let candidate = dir.join(format!("{name}.{extension}"));
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    name.into()
}

/// `canonicalize` sem o prefixo `\\?\` do Windows, que o `cmd` e o Git não aceitam.
/// Nos outros sistemas é o `canonicalize` comum.
pub trait Canonical {
    fn canonical(&self) -> std::io::Result<std::path::PathBuf>;
}

impl Canonical for std::path::Path {
    fn canonical(&self) -> std::io::Result<std::path::PathBuf> {
        dunce::canonicalize(self)
    }
}

/// Os manifestos escrevem `python3`; no Windows o interpretador instalado costuma ser `python`
/// (e o `python3` de `WindowsApps` só abre a loja).
pub fn plugin_program(program: &str) -> &str {
    #[cfg(windows)]
    if program == "python3"
        && !std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths)
                .any(|dir| !dir.ends_with("WindowsApps") && dir.join("python3.exe").is_file())
        })
    {
        return "python";
    }
    program
}
