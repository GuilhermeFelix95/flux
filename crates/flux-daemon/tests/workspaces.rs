use std::{fs, path::Path, process::Command, time::Duration};

use flux_daemon::{config::Workspaces, db, git, workspace::Service};
use serde_json::{Value, json};

fn sh(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Repositório com um commit, uma mudança staged e outra fora do staging.
fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    sh(path, &["init", "-q", "-b", "main"]);
    fs::write(path.join("a.txt"), "um\n").unwrap();
    fs::write(path.join(".gitignore"), "*.env\n").unwrap();
    sh(path, &["add", "-A"]);
    sh(path, &["commit", "-qm", "base"]);
    fs::write(path.join("staged.txt"), "staged\n").unwrap();
    sh(path, &["add", "staged.txt"]);
    fs::write(path.join("a.txt"), "dois\n").unwrap();
    dir
}

fn user_state(path: &Path) -> (String, String, Vec<u8>) {
    (
        sh(path, &["rev-parse", "HEAD"]),
        sh(path, &["branch", "--list"]),
        fs::read(path.join(".git/index")).unwrap(),
    )
}

fn checkpoint(dir: &Path, tmp: &Path, keep: usize) -> u32 {
    git::checkpoint(dir, tmp, "thr", keep, Duration::from_secs(3600))
        .unwrap()
        .turn
}

#[test]
fn checkpoint_diff_and_rollback_leave_index_and_head_alone() {
    let dir = repo();
    let path = dir.path();
    let tmp = tempfile::tempdir().unwrap();
    let before = user_state(path);

    assert_eq!(checkpoint(path, tmp.path(), 50), 1);
    fs::write(path.join("a.txt"), "tres\n").unwrap();
    fs::write(path.join("novo.txt"), "novo\n").unwrap();
    fs::remove_file(path.join("staged.txt")).unwrap();
    fs::write(path.join("segredo.env"), "x\n").unwrap();
    assert_eq!(checkpoint(path, tmp.path(), 50), 2);

    let first = git::diff_turn(path, "thr", 1).unwrap().patch;
    assert!(first.contains("+dois") && first.contains("+staged"));
    let second = git::diff_turn(path, "thr", 2).unwrap().patch;
    assert!(second.contains("+tres") && second.contains("+novo"));
    assert!(!second.contains("segredo.env"));
    assert!(
        git::diff_working(path, tmp.path(), None)
            .unwrap()
            .patch
            .contains("+novo")
    );

    let safety = git::rollback(path, tmp.path(), "thr", 1).unwrap();
    assert_eq!(fs::read_to_string(path.join("a.txt")).unwrap(), "dois\n");
    assert_eq!(
        fs::read_to_string(path.join("staged.txt")).unwrap(),
        "staged\n"
    );
    assert!(!path.join("novo.txt").exists());
    assert!(path.join("segredo.env").exists());
    assert_eq!(user_state(path), before);

    // Desfazer a reversão.
    git::rollback(path, tmp.path(), "thr", safety.turn).unwrap();
    assert_eq!(fs::read_to_string(path.join("novo.txt")).unwrap(), "novo\n");
    assert!(!path.join("staged.txt").exists());
    assert_eq!(user_state(path), before);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[test]
fn rollback_refuses_to_overwrite_ignored_file() {
    let dir = repo();
    let path = dir.path();
    let tmp = tempfile::tempdir().unwrap();
    fs::write(path.join("local.cfg"), "antigo\n").unwrap();
    checkpoint(path, tmp.path(), 50);
    fs::remove_file(path.join("local.cfg")).unwrap();
    fs::write(path.join(".gitignore"), "*.env\n*.cfg\n").unwrap();
    fs::write(path.join("local.cfg"), "só local\n").unwrap();

    let error = git::rollback(path, tmp.path(), "thr", 1).unwrap_err();
    assert!(error.to_string().contains("local.cfg"), "{error}");
    assert_eq!(
        fs::read_to_string(path.join("local.cfg")).unwrap(),
        "só local\n"
    );
}

#[test]
fn retention_keeps_the_newest() {
    let dir = repo();
    let tmp = tempfile::tempdir().unwrap();
    for _ in 0..4 {
        checkpoint(dir.path(), tmp.path(), 2);
    }
    let turns: Vec<u32> = git::checkpoints(dir.path(), "thr")
        .unwrap()
        .iter()
        .map(|c| c.turn)
        .collect();
    assert_eq!(turns, [3, 4]);
    assert!(git::checkpoints(dir.path(), "../x").is_err());
}

#[test]
fn projects_and_worktrees() {
    let dir = repo();
    let data = tempfile::tempdir().unwrap();
    let conn = db::open(&data.path().join("flux.db")).unwrap();
    let settings = Workspaces::default();
    let service = Service {
        db: &conn,
        settings: &settings,
        worktrees: data.path().join("worktrees"),
        tmp: data.path().join("tmp"),
    };
    let call = |method: &str, params: Value| service.call(method, params);

    let project = call("project.add", json!({"path": dir.path()})).unwrap();
    assert_eq!(
        call("project.add", json!({"path": dir.path()})).unwrap(),
        project
    );
    let create = |name: &str, base: Value| {
        call(
            "workspace.create",
            json!({"project_id": project["id"], "name": name, "base_branch": base}),
        )
    };
    assert!(create("x", json!("--upload-pack=x")).is_err());
    assert!(create("///", Value::Null).is_err());
    let bad_branch = json!({"project_id": project["id"], "name": "y", "branch": "-D"});
    assert!(call("workspace.create", bad_branch).is_err());

    let created = create("Minha Tarefa", Value::Null).unwrap();
    assert_eq!(created["branch"], "flux/minha-tarefa");
    let worktree = Path::new(created["path"].as_str().unwrap());
    assert!(worktree.starts_with(data.path().join("worktrees")));
    assert!(worktree.join("a.txt").exists());
    assert_eq!(
        call("workspace.list", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(call("project.remove", json!({"project_id": project["id"]})).is_err());

    fs::write(worktree.join("sujo.txt"), "x").unwrap();
    let target = json!({"workspace_id": created["id"]});
    assert!(call("workspace.remove", target).is_err());
    assert!(worktree.exists());
    call(
        "workspace.remove",
        json!({"workspace_id": created["id"], "force": true}),
    )
    .unwrap();
    assert!(!worktree.exists());
    assert!(sh(dir.path(), &["branch", "--list"]).contains("flux/minha-tarefa"));

    call("project.remove", json!({"project_id": project["id"]})).unwrap();
    assert!(dir.path().join("a.txt").exists());
}

#[test]
fn workspace_file_read_and_write_enforce_version_and_path_safety() {
    let dir = repo();
    let data = tempfile::tempdir().unwrap();
    let conn = db::open(&data.path().join("flux.db")).unwrap();
    let settings = Workspaces::default();
    let service = Service {
        db: &conn,
        settings: &settings,
        worktrees: data.path().join("worktrees"),
        tmp: data.path().join("tmp"),
    };

    let project = service
        .call("project.add", json!({"path": dir.path()}))
        .unwrap();
    let workspaces = service.call("workspace.list", json!({})).unwrap();
    let ws_id = workspaces[0]["id"].as_str().unwrap();
    assert_eq!(workspaces[0]["project_id"], project["id"]);

    let read = service
        .call(
            "workspace.file_read",
            json!({"workspace_id": ws_id, "path": "a.txt"}),
        )
        .unwrap();
    assert_eq!(read["content"], "dois\n");
    let v1 = read["version"].as_str().unwrap();

    // Salvamento válido atualiza disco e devolve nova versão.
    let write = service
        .call(
            "workspace.file_write",
            json!({
                "workspace_id": ws_id,
                "path": "a.txt",
                "content": "tres\n",
                "expected_version": v1,
            }),
        )
        .unwrap();
    assert_eq!(write["status"], "saved");
    assert_ne!(write["version"].as_str().unwrap(), v1);
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "tres\n"
    );

    // Modificação externa após leitura gera conflito sem sobrescrever.
    fs::write(dir.path().join("a.txt"), "externo\n").unwrap();
    let conflict = service
        .call(
            "workspace.file_write",
            json!({
                "workspace_id": ws_id,
                "path": "a.txt",
                "content": "stale\n",
                "expected_version": v1,
            }),
        )
        .unwrap();
    assert_eq!(conflict["status"], "conflict");
    assert_eq!(conflict["disk_content"], "externo\n");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "externo\n"
    );

    // Salvar como novo arquivo cria exclusivamente sem sobrescrever existente.
    let created = service
        .call(
            "workspace.file_write",
            json!({
                "workspace_id": ws_id,
                "path": "a.copia.txt",
                "content": "stale\n",
                "create_new": true,
            }),
        )
        .unwrap();
    assert_eq!(created["status"], "saved");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.copia.txt")).unwrap(),
        "stale\n"
    );
    assert!(
        service
            .call(
                "workspace.file_write",
                json!({
                    "workspace_id": ws_id,
                    "path": "a.copia.txt",
                    "content": "outra\n",
                    "create_new": true,
                }),
            )
            .is_err()
    );
    assert!(
        service
            .call(
                "workspace.file_write",
                json!({
                    "workspace_id": ws_id,
                    "path": "../fora.txt",
                    "content": "x",
                    "create_new": true,
                }),
            )
            .is_err()
    );
}

#[test]
fn pending_changes_include_unpushed_commits() {
    let dir = repo();
    let path = dir.path();
    let tmp = tempfile::tempdir().unwrap();
    let remote = tempfile::tempdir().unwrap();
    sh(remote.path(), &["init", "-q", "--bare"]);
    sh(path, &["add", "-A"]);
    sh(path, &["commit", "-qm", "enviado"]);
    let url = remote.path().to_str().unwrap();
    sh(path, &["remote", "add", "origin", url]);
    sh(path, &["push", "-q", "origin", "main"]);
    let pending = || {
        let status = git::status(path).unwrap();
        let files: Vec<_> = status
            .changes
            .into_iter()
            .map(|c| (c.path, c.unpushed))
            .collect();
        let patch = git::diff_working(path, tmp.path(), None).unwrap().patch;
        (status.unpushed_commits, files, patch)
    };
    assert_eq!(pending(), (0, vec![], String::new()));

    fs::write(path.join("local.txt"), "commitado\n").unwrap();
    sh(path, &["add", "-A"]);
    sh(path, &["commit", "-qm", "local"]);
    fs::write(path.join("solto.txt"), "solto\n").unwrap();
    let (commits, files, patch) = pending();
    assert_eq!(commits, 1);
    assert_eq!(
        files,
        [("local.txt".into(), true), ("solto.txt".into(), false)]
    );
    assert!(patch.contains("+commitado") && patch.contains("+solto"));
    assert!(!patch.contains("+dois"), "já enviado: {patch}");

    sh(path, &["push", "-q", "origin", "main"]);
    let (commits, files, patch) = pending();
    assert_eq!((commits, files), (0, vec![("solto.txt".into(), false)]));
    assert!(patch.contains("+solto") && !patch.contains("+commitado"));
}
