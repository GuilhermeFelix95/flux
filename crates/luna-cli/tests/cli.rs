//! Exige o `luna-daemon` já compilado ao lado do `luna` (`cargo build --workspace`).

use std::{path::Path, process::Command};

fn luna(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_luna"))
        .args(args)
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("c"))
        .env("XDG_DATA_HOME", dir.join("d"))
        .env("XDG_STATE_HOME", dir.join("s"))
        .env("XDG_RUNTIME_DIR", dir.join("r"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn starts_daemon_runs_lists_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    assert_eq!(luna(dir, &["daemon", "status"]), "daemon parado\n");

    let id = luna(dir, &["run", "--", "sleep", "30"]);
    let id = id.trim();
    let list = luna(dir, &["ls"]);
    assert!(list.contains(id) && list.contains("sleep 30"), "{list}");
    assert!(luna(dir, &["ls", "--json"]).contains("\"terminals\""));
    luna(dir, &["config", "reload"]);
    luna(dir, &["kill", id]);
    assert_eq!(luna(dir, &["ls"]), "");

    // Projeto, worktree e terminal dentro dela.
    let repo = dir.join("repo");
    std::fs::create_dir(&repo).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "base",
            "--allow-empty",
        ],
    ] {
        let status = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    }
    let project = luna(dir, &["project", "add", repo.to_str().unwrap()]);
    let created = luna(dir, &["new", project.trim(), "tarefa"]);
    let (workspace, path) = created.trim().split_once('\t').unwrap();
    let id = luna(dir, &["run", workspace, "--", "sleep", "30"]);
    let list = luna(dir, &["ls"]);
    assert!(
        list.contains(path) && list.contains("luna/tarefa"),
        "{list}"
    );

    std::fs::write(Path::new(path).join("f.txt"), "conteudo\n").unwrap();
    assert!(luna(dir, &["diff", workspace]).contains("+conteudo"));
    assert_eq!(luna(dir, &["checkpoint", workspace]), "checkpoint 1\n");
    luna(dir, &["remove", workspace, "--force"]);
    assert!(!Path::new(path).exists());
    assert!(!luna(dir, &["ls"]).contains(id.trim()));
    luna(dir, &["daemon", "stop"]);
}
