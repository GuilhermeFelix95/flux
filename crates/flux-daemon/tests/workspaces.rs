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

    // Toda branch é listada, com a pasta que já a usa, e trocar de branch não cria worktree.
    let free = || call("workspace.branches", json!({"project_id": project["id"]})).unwrap();
    let listed = free();
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.contains(&json!(["flux/minha-tarefa", null])));
    assert!(listed.iter().any(|branch| branch[1].is_string()));
    fs::write(dir.path().join("local.txt"), "x").unwrap();
    let main = call("workspace.list", json!({})).unwrap()[0].clone();
    let switch = |branch: &str| {
        call(
            "workspace.switch_branch",
            json!({"workspace_id": main["id"], "branch": branch}),
        )
    };
    assert!(switch("nao-existe").is_err());
    assert!(switch("-f").is_err());
    let switched = switch("flux/minha-tarefa").unwrap();
    assert_eq!(switched["branch"], "flux/minha-tarefa");
    assert_eq!(switched["path"], main["path"]);
    assert!(dir.path().join("local.txt").exists());
    assert_eq!(
        call("workspace.list", json!({}))
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    fs::remove_file(dir.path().join("local.txt")).unwrap();

    call("project.remove", json!({"project_id": project["id"]})).unwrap();
    assert!(dir.path().join("a.txt").exists());
}

#[test]
fn a_new_worktree_gets_the_ignored_env_files_but_not_ignored_folders() {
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
    fs::write(dir.path().join(".gitignore"), ".env*\ndeps/\n").unwrap();
    fs::create_dir_all(dir.path().join("app")).unwrap();
    fs::create_dir_all(dir.path().join("deps")).unwrap();
    for file in [".env", "app/.env.local", "deps/.env"] {
        fs::write(dir.path().join(file), "SEGREDO=1").unwrap();
    }
    fs::write(dir.path().join("app/keep"), "x").unwrap();
    sh(dir.path(), &["add", ".gitignore", "app/keep"]);
    sh(dir.path(), &["commit", "-qm", "ignora"]);

    let project = service
        .call("project.add", json!({"path": dir.path()}))
        .unwrap();
    let created = service
        .call(
            "workspace.create",
            json!({"project_id": project["id"], "name": "com env", "use_worktree": true}),
        )
        .unwrap();
    let worktree = Path::new(created["path"].as_str().unwrap());
    assert!(worktree.join(".env").exists());
    assert!(worktree.join("app/.env.local").exists());
    assert!(!worktree.join("deps").exists());
}

#[test]
fn worktreeinclude_replaces_the_default_list_of_local_files() {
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
    fs::write(dir.path().join(".gitignore"), ".env\nsecrets.json\n").unwrap();
    fs::write(
        dir.path().join(".worktreeinclude"),
        "secrets.json\nsolto.txt\n",
    )
    .unwrap();
    sh(dir.path(), &["add", ".gitignore", ".worktreeinclude"]);
    sh(dir.path(), &["commit", "-qm", "lista"]);
    for file in [".env", "secrets.json", "solto.txt"] {
        fs::write(dir.path().join(file), "x").unwrap();
    }

    let project = service
        .call("project.add", json!({"path": dir.path()}))
        .unwrap();
    let created = service
        .call(
            "workspace.create",
            json!({"project_id": project["id"], "name": "lista", "use_worktree": true}),
        )
        .unwrap();
    let worktree = Path::new(created["path"].as_str().unwrap());
    assert!(worktree.join("secrets.json").exists());
    // Fora da lista, ou não ignorado pelo Git: não vai.
    assert!(!worktree.join(".env").exists());
    assert!(!worktree.join("solto.txt").exists());
}

#[test]
fn switching_takes_the_branch_back_from_a_clean_flux_worktree() {
    let dir = repo();
    let data = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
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
    let main = call("workspace.list", json!({})).unwrap()[0].clone();
    let switch = |branch: &str| {
        call(
            "workspace.switch_branch",
            json!({"workspace_id": main["id"], "branch": branch}),
        )
    };
    let holder_of = |branch: &str| {
        call("workspace.branches", json!({"project_id": project["id"]}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b[0] == branch)
            .unwrap()[1]
            .clone()
    };

    let created = call(
        "workspace.create",
        json!({"project_id": project["id"], "name": "presa"}),
    )
    .unwrap();
    let worktree = Path::new(created["path"].as_str().unwrap());

    // Com alterações, a worktree fica com a branch.
    fs::write(worktree.join("sujo.txt"), "x").unwrap();
    assert!(holder_of("flux/presa").is_string());
    assert!(switch("flux/presa").is_err());
    fs::remove_file(worktree.join("sujo.txt")).unwrap();

    // Limpa, ela aparece livre e a pasta do projeto fica com a branch.
    assert!(holder_of("flux/presa").is_null());
    assert_eq!(switch("flux/presa").unwrap()["branch"], "flux/presa");
    assert!(worktree.join("a.txt").exists());
    assert!(
        sh(worktree, &["branch", "--show-current"])
            .trim()
            .is_empty()
    );

    // Uma pasta do usuário nunca cede a branch.
    let mine = outside.path().join("minha");
    sh(
        dir.path(),
        &[
            "worktree",
            "add",
            "-b",
            "do-usuario",
            mine.to_str().unwrap(),
        ],
    );
    assert!(holder_of("do-usuario").is_string());
    assert!(switch("do-usuario").is_err());
    assert_eq!(
        sh(&mine, &["branch", "--show-current"]).trim(),
        "do-usuario"
    );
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

#[test]
fn temp_worktree_cleanup_preserves_changes_and_removes_clean() {
    let dir = repo();
    let root = dir.path();
    let data = tempfile::tempdir().unwrap();
    let wt = data.path().join("task-1");
    git::add_worktree(root, &wt, "flux/task-1", None).unwrap();
    let base = git::head(&wt).unwrap();
    assert!(!git::worktree_dirty(&wt, Some(&base)).unwrap());
    assert!(git::cleanup_temp_worktree(&wt, Some(&base)).unwrap());
    assert!(!wt.exists());

    let wt2 = data.path().join("task-2");
    git::add_worktree(root, &wt2, "flux/task-2", None).unwrap();
    let base2 = git::head(&wt2).unwrap();
    fs::write(wt2.join("local.txt"), "só local\n").unwrap();
    assert!(git::worktree_dirty(&wt2, Some(&base2)).unwrap());
    assert!(!git::cleanup_temp_worktree(&wt2, Some(&base2)).unwrap());
    assert!(wt2.join("local.txt").is_file());

    // Arquivo ignorado também impede a remoção.
    fs::remove_file(wt2.join("local.txt")).unwrap();
    fs::write(wt2.join("local.env"), "ignorado\n").unwrap();
    assert!(!git::cleanup_temp_worktree(&wt2, Some(&base2)).unwrap());
    assert!(wt2.join("local.env").is_file());

    // Commit local novo (HEAD diferente da base) também é preservado.
    fs::remove_file(wt2.join("local.env")).unwrap();
    fs::write(wt2.join("a.txt"), "commit local\n").unwrap();
    sh(&wt2, &["add", "-A"]);
    sh(&wt2, &["commit", "-qm", "local"]);
    assert!(!git::cleanup_temp_worktree(&wt2, Some(&base2)).unwrap());
    assert!(wt2.is_dir());
}

#[test]
fn cleanup_preserves_checkpoints_and_local_changes() {
    let dir = repo();
    let root = dir.path();
    let data = tempfile::tempdir().unwrap();
    let tmp = tempfile::tempdir().unwrap();

    // Worktree limpa com checkpoint: a remoção não apaga as refs compartilhadas.
    let clean = data.path().join("clean");
    git::add_worktree(root, &clean, "flux/clean", None).unwrap();
    let base = git::head(&clean).unwrap();
    let cp = git::checkpoint(
        &clean,
        tmp.path(),
        "thr_clean",
        50,
        Duration::from_secs(3600),
    )
    .unwrap();
    assert!(git::cleanup_temp_worktree(&clean, Some(&base)).unwrap());
    assert!(!clean.exists());
    let refs = git::checkpoints(root, "thr_clean").unwrap();
    assert!(refs.iter().any(|c| c.turn == cp.turn), "{refs:?}");

    // Worktree com mudança local e checkpoint: cleanup preserva diretório, arquivo e diff.
    let dirty = data.path().join("dirty");
    git::add_worktree(root, &dirty, "flux/dirty", None).unwrap();
    let base_dirty = git::head(&dirty).unwrap();
    fs::write(dirty.join("a.txt"), "mudanca local\n").unwrap();
    let cp_dirty = git::checkpoint(
        &dirty,
        tmp.path(),
        "thr_dirty",
        50,
        Duration::from_secs(3600),
    )
    .unwrap();
    assert!(!git::cleanup_temp_worktree(&dirty, Some(&base_dirty)).unwrap());
    assert_eq!(
        fs::read_to_string(dirty.join("a.txt")).unwrap(),
        "mudanca local\n"
    );
    let diff = git::diff_turn(&dirty, "thr_dirty", cp_dirty.turn).unwrap();
    assert!(diff.patch.contains("+mudanca local"), "{}", diff.patch);
    let refs = git::checkpoints(root, "thr_dirty").unwrap();
    assert!(refs.iter().any(|c| c.turn == cp_dirty.turn), "{refs:?}");
}

#[test]
fn subagent_worktree_rollback_fails_closed_and_never_touches_main() {
    let dir = repo();
    let data = tempfile::tempdir().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let conn = db::open(&data.path().join("flux.db")).unwrap();
    let settings = Workspaces::default();
    let service = Service {
        db: &conn,
        settings: &settings,
        worktrees: data.path().join("worktrees"),
        tmp: tmp.path().to_path_buf(),
    };
    let project = service
        .call("project.add", json!({"path": dir.path()}))
        .unwrap();
    let main_ws = service.call("workspace.list", json!({})).unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = service
        .call(
            "workspace.create",
            json!({"project_id": project["id"], "name": "outra", "use_worktree": true}),
        )
        .unwrap();
    let other_id = other["id"].as_str().unwrap().to_owned();
    let other_path = other["path"].as_str().unwrap().to_owned();

    let wt = data.path().join("worktrees/task_reg");
    git::add_worktree(dir.path(), &wt, "flux/reg", None).unwrap();
    conn.execute(
        "INSERT INTO blocks (id, workspace_id, kind, title, created_at, updated_at)
         VALUES ('blk_child', ?1, 'chat_acp', 'sub', 1, 1)",
        [&main_ws],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO agent_threads
         (id, workspace_id, block_id, provider_id, permission_mode, created_at, updated_at)
         VALUES ('thr_child', ?1, 'blk_child', 'mock', 'ask', 1, 1)",
        [&main_ws],
    )
    .unwrap();
    let wt_str = wt.to_str().unwrap();
    let info = json!({
        "task_id": "task_reg",
        "parent_thread_id": "thr_parent",
        "child_thread_id": "thr_child",
        "title": "sub",
        "role": "Executor",
        "provider": "mock",
        "isolation": "worktree",
        "worktree_path": wt_str,
        "status": "completed",
        "started_at": 1
    })
    .to_string();
    conn.execute(
        "INSERT INTO subagents (task_id, child_thread_id, parent_thread_id, info, cwd)
         VALUES ('task_reg', 'thr_child', 'thr_parent', ?1, ?2)",
        rusqlite::params![&info, wt_str],
    )
    .unwrap();

    fs::write(wt.join("a.txt"), "estado worktree\n").unwrap();
    let cp = git::checkpoint(&wt, tmp.path(), "thr_child", 50, Duration::from_secs(3600)).unwrap();
    fs::write(wt.join("a.txt"), "depois\n").unwrap();
    fs::write(dir.path().join("a.txt"), "principal\n").unwrap();

    // Rollback da thread do filho aplica na worktree, nunca no workspace principal.
    service
        .call(
            "workspace.rollback",
            json!({"workspace_id": main_ws, "thread_id": "thr_child", "turn": cp.turn}),
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(wt.join("a.txt")).unwrap(),
        "estado worktree\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "principal\n"
    );

    // Thread de outro workspace é recusada sem tocar o workspace alvo.
    let other_file = Path::new(&other_path).join("a.txt");
    fs::write(&other_file, "outra principal\n").unwrap();
    let err = service
        .call(
            "workspace.rollback",
            json!({"workspace_id": other_id, "thread_id": "thr_child", "turn": cp.turn}),
        )
        .unwrap_err();
    assert!(err.to_string().contains("não pertence"), "{err}");
    assert_eq!(
        fs::read_to_string(&other_file).unwrap(),
        "outra principal\n"
    );

    // Metadados corrompidos falham fechado.
    conn.execute(
        "UPDATE subagents SET info = '{' WHERE child_thread_id = 'thr_child'",
        [],
    )
    .unwrap();
    let err = service
        .call(
            "workspace.rollback",
            json!({"workspace_id": main_ws, "thread_id": "thr_child", "turn": cp.turn}),
        )
        .unwrap_err();
    assert!(err.to_string().contains("inválidos"), "{err}");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "principal\n"
    );
    conn.execute(
        "UPDATE subagents SET info = ?1 WHERE child_thread_id = 'thr_child'",
        [&info],
    )
    .unwrap();

    // Worktree ausente: rollback falha fechado; leitura de refs continua disponível.
    fs::remove_dir_all(&wt).unwrap();
    fs::write(dir.path().join("a.txt"), "principal depois\n").unwrap();
    let err = service
        .call(
            "workspace.rollback",
            json!({"workspace_id": main_ws, "thread_id": "thr_child", "turn": cp.turn}),
        )
        .unwrap_err();
    assert!(err.to_string().contains("ausente"), "{err}");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "principal depois\n"
    );
    let refs = service
        .call(
            "workspace.checkpoints",
            json!({"workspace_id": main_ws, "thread_id": "thr_child"}),
        )
        .unwrap();
    assert!(!refs.as_array().unwrap().is_empty(), "{refs}");
    let diff = service
        .call(
            "workspace.diff",
            json!({"workspace_id": main_ws, "thread_id": "thr_child", "turn": cp.turn}),
        )
        .unwrap();
    assert!(diff["patch"].as_str().unwrap().contains("estado worktree"));

    // Erro SQL (tabela ausente) também falha fechado sem alterar o principal.
    conn.execute("DROP TABLE subagents", []).unwrap();
    fs::write(dir.path().join("a.txt"), "nao mexer\n").unwrap();
    let err = service
        .call(
            "workspace.rollback",
            json!({"workspace_id": main_ws, "thread_id": "thr_child", "turn": cp.turn}),
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("subagents") || err.to_string().contains("no such table"),
        "{err}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "nao mexer\n"
    );
}
