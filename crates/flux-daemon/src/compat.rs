//! Operações Unix usadas pelo daemon e seus equivalentes no Windows.

use std::{io, path::Path, process::Command};

/// Restringe o modo do arquivo. No Windows a pasta do perfil já é privada do usuário.
pub(crate) fn set_mode(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(windows)]
    {
        let _ = mode;
        std::fs::metadata(path).map(drop)
    }
}

/// Arquivo criado já privado (`0600` no Unix).
pub(crate) fn private_file(options: &mut std::fs::OpenOptions) -> &mut std::fs::OpenOptions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Diretório criado já privado (`0700` no Unix).
pub(crate) fn private_dir(builder: &mut std::fs::DirBuilder) -> &mut std::fs::DirBuilder {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
}

/// O filho lidera um grupo próprio, para ser encerrado junto com os descendentes.
/// No Windows o encerramento percorre a árvore pelo PID.
pub(crate) fn new_group(command: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
}

/// Mata o grupo liderado por `pid` e todos os descendentes.
pub(crate) fn kill_group(pid: u32) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(pid)
        && pid > 1
    {
        // SAFETY: só envia um sinal ao grupo criado por `new_group`.
        unsafe { libc::killpg(pid, libc::SIGKILL) };
    }
    #[cfg(windows)]
    flux_protocol::os::kill_tree(pid);
}
