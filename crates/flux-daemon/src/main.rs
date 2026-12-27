use std::path::PathBuf;

use anyhow::{Context, Result};
use directories::ProjectDirs;
use flux_daemon::{
    config::Config,
    db,
    server::{Daemon, Paths},
};

fn main() -> Result<()> {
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
    tokio::runtime::Runtime::new()?.block_on(Daemon::new(paths, config, database).serve())?;
    Ok(())
}
