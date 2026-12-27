use anyhow::{Context, Result};
use directories::ProjectDirs;
use luna_daemon::{config::Config, db};

fn main() -> Result<()> {
    let dirs = ProjectDirs::from("", "", "luna").context("diretório do usuário não encontrado")?;
    Config::load(&dirs.config_dir().join("config.toml"))?;
    let db_path = dirs.data_dir().join("luna.db");
    db::open(&db_path)?;
    println!(
        "luna-daemon: configuração válida, banco em {}",
        db_path.display()
    );
    Ok(())
}
