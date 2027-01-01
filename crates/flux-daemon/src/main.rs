use flux_protocol::{tr, trf};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use directories::ProjectDirs;
use flux_daemon::{
    config::Config,
    db,
    server::{Daemon, Paths},
};

fn parse_ui_fd() -> Result<Option<flux_protocol::ipc::Stream>> {
    let mut args = std::env::args().skip(1);
    let mut raw: Option<i32> = None;
    while let Some(arg) = args.next() {
        if arg == "--ui-fd" {
            let val = args.next().context(tr!(
                "faltou número do FD após --ui-fd",
                "missing the FD number after --ui-fd"
            ))?;
            let fd: i32 = val.parse().context(tr!(
                "--ui-fd deve ser um inteiro",
                "--ui-fd must be an integer"
            ))?;
            if fd < 3 {
                bail!(trf!("--ui-fd inválido: {fd}", "invalid --ui-fd: {fd}"));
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
            bail!(trf!(
                "--ui-fd inválido ou fechado: {fd}",
                "invalid or closed --ui-fd: {fd}"
            ));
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
            bail!(trf!(
                "--ui-fd não é um socket AF_UNIX válido: {fd}",
                "--ui-fd is not a valid AF_UNIX socket: {fd}"
            ));
        }
        let stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(fd) };
        Ok(Some(stream))
    }
    #[cfg(not(unix))]
    {
        let _ = fd;
        bail!(tr!(
            "--ui-fd não suportado nesta plataforma",
            "--ui-fd is not supported on this platform"
        ));
    }
}

fn main() -> Result<()> {
    // O macOS só atualiza a permissão de gravar a tela para um processo novo.
    #[cfg(target_os = "macos")]
    if std::env::args().any(|arg| arg == flux_computer::SCREEN_CHECK_FLAG) {
        std::process::exit(i32::from(!flux_computer::screen_allowed()));
    }
    flux_protocol::os::init_env();
    flux_protocol::i18n::set_language(None);
    let ui_stream = parse_ui_fd()?;
    let dirs = ProjectDirs::from("", "", "flux").context(tr!(
        "diretório do usuário não encontrado",
        "user directory not found"
    ))?;
    let config_path = dirs.config_dir().join("config.toml");
    // Config inválida não impede o daemon de subir.
    let config = Config::load(&config_path).unwrap_or_else(|error| {
        eprintln!(
            "{}",
            trf!(
                "{error:#}; usando a configuração padrão",
                "{error:#}; using the default configuration"
            )
        );
        Config::default()
    });
    let database = db::open(&dirs.data_dir().join("flux.db"))?;
    let state: PathBuf = dirs
        .state_dir()
        .map_or_else(|| dirs.data_dir().join("state"), PathBuf::from);
    // Antes de qualquer thread: o ambiente do processo só muda aqui.
    if let Some(path) = flux_daemon::tools::search_path(&dirs.data_dir().join("agents")) {
        unsafe { std::env::set_var("PATH", path) };
    }
    let paths = Paths {
        config: config_path,
        scrollback: state.join("scrollback"),
        runtime: flux_protocol::runtime_dir().context(tr!(
            "diretório de runtime não encontrado",
            "runtime directory not found"
        ))?,
        worktrees: dirs.data_dir().join("worktrees"),
    };
    tokio::runtime::Runtime::new()?
        .block_on(Daemon::new(paths, config, database).serve_with_ui(ui_stream))?;
    Ok(())
}
