use flux_protocol::{tr, trf};
use std::{fs, path::Path, time::Duration};

use anyhow::{Context, Result, ensure};
use rusqlite::Connection;

/// Migrations em ordem; a posição + 1 é o `user_version` resultante.
const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_memory.sql"),
    include_str!("../migrations/0003_vault.sql"),
    include_str!("../migrations/0004_subagents.sql"),
    include_str!("../migrations/0005_bots.sql"),
    // Primeiro turno da conversa atual; os anteriores ficam só como histórico.
    "ALTER TABLE agent_threads ADD COLUMN context_from INTEGER NOT NULL DEFAULT 0;",
    include_str!("../migrations/0006_bot_profile.sql"),
    include_str!("../migrations/0007_bot_work.sql"),
];

/// Abre o banco, restringe o acesso ao usuário e aplica as migrations pendentes.
pub fn open(path: &Path) -> Result<Connection> {
    let dir = path.parent().context(tr!(
        "caminho do banco sem diretório",
        "database path has no directory"
    ))?;
    fs::create_dir_all(dir).with_context(|| format!("criar {}", dir.display()))?;
    restrict(dir, 0o700)?;

    let mut conn = Connection::open(path)?;
    // Antes do WAL: os arquivos -wal e -shm herdam a permissão do banco.
    restrict(path, 0o600)?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    // Antes de qualquer alteração; sem cópia íntegra o banco não é tocado.
    backup_before_migration(&conn, path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    migrate(&mut conn)?;
    // Turnos de um daemon anterior não têm mais quem os termine.
    conn.execute_batch(
        "UPDATE bot_runs SET status = COALESCE((SELECT status FROM agent_turns WHERE id = turn_id AND status IN ('completed','failed','cancelled')), 'interrupted'), error = CASE WHEN EXISTS(SELECT 1 FROM agent_turns WHERE id = turn_id AND status IN ('completed','failed','cancelled')) THEN error ELSE 'Daemon reiniciado durante a execução' END WHERE status IN ('running','scheduled');
         UPDATE agent_turns SET status = 'cancelled' WHERE status IN ('running', 'waiting_approval');
         UPDATE agent_threads SET state = 'idle' WHERE state IN ('working', 'waiting_approval');",
    )?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let current: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let current = current as usize;
    ensure!(
        current <= MIGRATIONS.len(),
        trf!(
            "banco na versão {current}, mais nova que este daemon ({}). Atualize o Flux.",
            "database is at version {current}, newer than this daemon ({}). Update Flux.",
            MIGRATIONS.len()
        )
    );
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", u32::try_from(index + 1)?)?;
        tx.commit()?;
    }
    Ok(())
}

/// Banco existente com migration pendente: cópia consistente (inclui o que está no WAL) em
/// `<banco>.v<versão>.bak`. Um backup já gravado nunca é sobrescrito.
fn backup_before_migration(conn: &Connection, path: &Path) -> Result<()> {
    let version: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version == 0 || version as usize >= MIGRATIONS.len() {
        return Ok(());
    }
    let name = path
        .file_name()
        .context(tr!("banco sem nome", "database has no name"))?
        .to_string_lossy();
    let mut target = path.with_file_name(format!("{name}.v{version}.bak"));
    if target.exists() {
        let stamp = std::time::UNIX_EPOCH.elapsed()?.as_nanos();
        target = path.with_file_name(format!("{name}.v{version}.{stamp}.bak"));
    }
    let partial = target.with_extension("bak.tmp");
    let copy = || -> Result<()> {
        let _ = fs::remove_file(&partial);
        // Arquivo vazio já restrito: o `VACUUM INTO` aceita e mantém a permissão.
        fs::File::create_new(&partial)?;
        restrict(&partial, 0o600)?;
        conn.execute(
            "VACUUM INTO ?1",
            [partial
                .to_str()
                .context(tr!("caminho inválido", "invalid path"))?],
        )?;
        let check: String =
            Connection::open(&partial)?.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        ensure!(
            check == "ok",
            trf!("cópia corrompida: {check}", "corrupted copy: {check}")
        );
        fs::File::open(&partial)?.sync_all()?;
        fs::rename(&partial, &target)?;
        #[cfg(unix)]
        fs::File::open(
            path.parent()
                .context(tr!("sem diretório", "no directory"))?,
        )?
        .sync_all()?;
        Ok(())
    };
    copy()
        .inspect_err(|_| {
            let _ = fs::remove_file(&partial);
        })
        .with_context(|| {
            trf!(
                "backup do banco falhou; migração não aplicada ({})",
                "database backup failed; migration not applied ({})",
                target.display()
            )
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn version(conn: &Connection) -> u32 {
        conn.query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
    }

    /// Banco na versão 3 cujo último dado só existe no WAL (conexão antiga ainda aberta).
    fn old_database(path: &Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        for sql in &MIGRATIONS[..3] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 3).unwrap();
        conn.execute_batch("CREATE TABLE marca (v TEXT); INSERT INTO marca VALUES ('no wal');")
            .unwrap();
        conn
    }

    #[test]
    fn migration_is_backed_up_including_the_wal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flux.db");
        let _old = old_database(&path);
        assert_eq!(version(&open(&path).unwrap()), MIGRATIONS.len() as u32);
        let backup = Connection::open(dir.path().join("flux.db.v3.bak")).unwrap();
        assert_eq!(version(&backup), 3);
        let value: String = backup
            .query_row("SELECT v FROM marca", [], |r| r.get(0))
            .unwrap();
        assert_eq!(value, "no wal");
        // Reabrir já migrado não cria outra cópia.
        open(&path).unwrap();
        let copies = fs::read_dir(dir.path())
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().ends_with(".bak")
            })
            .count();
        assert_eq!(copies, 1);
    }

    #[test]
    fn failed_backup_leaves_the_database_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flux.db");
        let old = old_database(&path);
        // Um diretório no lugar do arquivo parcial impede a cópia.
        fs::create_dir(dir.path().join("flux.db.v3.bak.tmp")).unwrap();
        let error = open(&path).unwrap_err();
        assert!(
            format!("{error:#}").contains("migração não aplicada"),
            "{error:#}"
        );
        assert_eq!(version(&old), 3);
    }
}
