use std::{fs, path::Path, time::Duration};

use anyhow::{Context, Result, ensure};
use rusqlite::Connection;

/// Migrations em ordem; a posição + 1 é o `user_version` resultante.
const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_memory.sql"),
    include_str!("../migrations/0003_vault.sql"),
    include_str!("../migrations/0004_subagents.sql"),
];

/// Abre o banco, restringe o acesso ao usuário e aplica as migrations pendentes.
pub fn open(path: &Path) -> Result<Connection> {
    let dir = path.parent().context("caminho do banco sem diretório")?;
    fs::create_dir_all(dir).with_context(|| format!("criar {}", dir.display()))?;
    restrict(dir, 0o700)?;

    let mut conn = Connection::open(path)?;
    // Antes do WAL: os arquivos -wal e -shm herdam a permissão do banco.
    restrict(path, 0o600)?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    migrate(&mut conn)?;
    // Turnos de um daemon anterior não têm mais quem os termine.
    conn.execute_batch(
        "UPDATE agent_turns SET status = 'cancelled' WHERE status IN ('running', 'waiting_approval');
         UPDATE agent_threads SET state = 'idle' WHERE state IN ('working', 'waiting_approval');",
    )?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let current: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let current = current as usize;
    ensure!(
        current <= MIGRATIONS.len(),
        "banco na versão {current}, mais nova que este daemon ({}). Atualize o Flux.",
        MIGRATIONS.len()
    );
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", u32::try_from(index + 1)?)?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(unix)]
fn restrict(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .with_context(|| format!("restringir {}", path.display()))
}

// No Windows o diretório já herda a ACL do perfil do usuário.
#[cfg(not(unix))]
fn restrict(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}
