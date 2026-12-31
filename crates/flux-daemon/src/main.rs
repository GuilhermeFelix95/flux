use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use directories::ProjectDirs;
use flux_daemon::{
    config::Config,
    db,
    server::{Daemon, Paths},
};

fn parse_ui_fd() -> Result<Option<std::os::unix::net::UnixStream>> {
    let mut args = std::env::args().skip(1);
    let mut raw: Option<i32> = None;
    while let Some(arg) = args.next() {
        if arg == "--ui-fd" {
            let val = args.next().context("faltou número do FD após --ui-fd")?;
            let fd: i32 = val.parse().context("--ui-fd deve ser um inteiro")?;
            if fd < 3 {
                bail!("--ui-fd inválido: {fd}");
            }
            raw = Some(fd);
        }
    }
    let Some(fd) = raw else {
        return Ok(None);
    };
    #[cfg(unix)]
    {
        use std::os::unix::io::FromRawFd;
        // Marca FD_CLOEXEC imediatamente para que nenhum subprocesso ACP/PTY/plugin herde o canal.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags < 0 {
            bail!("--ui-fd inválido ou fechado: {fd}");
        }
        unsafe {
            libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
        // Valida que o descritor recebido é de fato um socket AF_UNIX.
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockname(
                fd,
                (&mut addr as *mut libc::sockaddr_un).cast::<libc::sockaddr>(),
                &mut len,
            )
        };
        if rc != 0 || addr.sun_family as i32 != libc::AF_UNIX {
            bail!("--ui-fd não é um socket AF_UNIX válido: {fd}");
        }
        let stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(fd) };
        Ok(Some(stream))
    }
    #[cfg(not(unix))]
    {
        let _ = fd;
        bail!("--ui-fd não suportado nesta plataforma");
    }
}

fn main() -> Result<()> {
    flux_protocol::i18n::set_language(None);
    let ui_stream = parse_ui_fd()?;
    let dirs = ProjectDirs::from("", "", "flux").context("diretório do usuário não encontrado")?;
    let config_path = dirs.config_dir().join("config.toml");
    // Config inválida não impede o daemon de subir.
    let config = Config::load(&config_path).unwrap_or_else(|error| {
        eprintln!("{error:#}; usando a configuração padrão");
        Config::default()
    });
    let database = db::open(&dirs.data_dir().join("flux.db"))?;
    let state: PathBuf = dirs
        .state_dir()
        .map_or_else(|| dirs.data_dir().join("state"), PathBuf::from);
    let paths = Paths {
        config: config_path,
        scrollback: state.join("scrollback"),
        runtime: flux_protocol::runtime_dir().context("diretório de runtime não encontrado")?,
        worktrees: dirs.data_dir().join("worktrees"),
    };
    tokio::runtime::Runtime::new()?
        .block_on(Daemon::new(paths, config, database).serve_with_ui(ui_stream))?;
    Ok(())
}
