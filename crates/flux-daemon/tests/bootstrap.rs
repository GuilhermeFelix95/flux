use std::fs;

use flux_daemon::{config::Config, db};

/// O exemplo da spec precisa continuar válido.
fn spec_example() -> &'static str {
    let spec = include_str!("../../../specs/03-database-and-storage.md");
    let toml = spec.split("```toml\n").nth(1).expect("bloco toml na spec");
    toml.split("```").next().expect("fim do bloco")
}

#[test]
fn spec_example_is_valid() {
    let config = Config::parse(spec_example()).unwrap();
    assert_eq!(config.general.font_ui, "Geist");
    assert_eq!(config.acp.providers["claude"].command, ["claude-agent-acp"]);
}

#[test]
fn missing_file_uses_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config::load(&dir.path().join("config.toml")).unwrap();
    assert_eq!(config.general.theme, "dark");
    assert_eq!(config.terminal.scrollback_lines, 10_000);
}

#[test]
fn rejects_bad_values() {
    for bad in [
        "[acp]\ndefault_permission_mode = \"yolo\"",
        "[terminal]\nscrolback_lines = 1",
        "[acp.providers.x]\ncommand = []",
        "[general",
    ] {
        assert!(Config::parse(bad).is_err(), "deveria rejeitar: {bad}");
    }
}

#[test]
fn migrates_once_and_keeps_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data/flux.db");
    let conn = db::open(&path).unwrap();
    conn.execute("INSERT INTO projects VALUES ('p', 'n', '/tmp/p', 0, 0)", [])
        .unwrap();
    drop(conn);

    let conn = db::open(&path).unwrap();
    let pragma = |name: &str| -> String {
        conn.query_row(
            &format!("SELECT CAST({name} AS TEXT) FROM pragma_{name}"),
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(pragma("journal_mode"), "wal");
    assert_eq!(pragma("foreign_keys"), "1");
    // Atualizado de 1 para 2 pela migration `0002_memory.sql` (tabela `memories`).
    assert_eq!(pragma("user_version"), "2");
    let count: i64 = conn
        .query_row("SELECT count(*) FROM projects", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&path), 0o600);
    }
}

#[test]
fn refuses_database_from_newer_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flux.db");
    db::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    assert!(db::open(&path).is_err());
    assert!(fs::metadata(&path).is_ok());
}
