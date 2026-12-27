//! Git pela CLI, sempre com vetor de argumentos. Checkpoints não tocam no
//! índice, no `HEAD` nem no histórico do usuário.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{Checkpoint, Diff};

/// Cabe num frame mesmo depois do escape JSON.
const MAX_DIFF: usize = 4 * 1024 * 1024;
const REFS: &str = "refs/flux/checkpoints";

fn command(dir: &Path, index: Option<&Path>) -> Command {
    let mut git = Command::new("git");
    // Variáveis herdadas (ex.: daemon iniciado por um hook) mudariam o alvo.
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_COMMON_DIR",
    ] {
        git.env_remove(name);
    }
    git.env("GIT_TERMINAL_PROMPT", "0");
    if let Some(index) = index {
        git.env("GIT_INDEX_FILE", index);
    }
    git.arg("-C").arg(dir);
    git
}

fn output(mut git: Command) -> Result<Vec<u8>> {
    let out = git.output().context("executar o git")?;
    if !out.status.success() {
        bail!("git: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

fn run(dir: &Path, index: Option<&Path>, args: &[&str]) -> Result<String> {
    let mut git = command(dir, index);
    git.args(args);
    Ok(String::from_utf8_lossy(&output(git)?).trim_end().to_owned())
}

pub fn toplevel(dir: &Path) -> Option<PathBuf> {
    run(dir, None, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(PathBuf::from)
}

/// `None` em HEAD destacado ou fora de um repositório.
pub fn current_branch(dir: &Path) -> Option<String> {
    run(dir, None, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok()
}

pub fn add_worktree(repo: &Path, path: &Path, branch: &str, base: Option<&str>) -> Result<()> {
    ensure!(
        !branch.starts_with('-'),
        "nome de branch inválido: {branch}"
    );
    run(repo, None, &["check-ref-format", "--branch", branch])
        .with_context(|| format!("nome de branch inválido: {branch}"))?;
    let base = base.unwrap_or("HEAD");
    let commit = run(
        repo,
        None,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )
    .with_context(|| format!("base sem commit: {base}"))?;
    let mut git = command(repo, None);
    git.args(["worktree", "add", "--quiet", "-b", branch, "--"])
        .arg(path)
        .arg(commit);
    output(git).map(drop)
}

/// Sem `force`, recusa arquivos modificados ou não rastreados. A branch fica.
pub fn remove_worktree(repo: &Path, path: &Path, force: bool) -> Result<()> {
    if !path.exists() {
        return run(repo, None, &["worktree", "prune"]).map(drop);
    }
    if !force {
        ensure!(
            run(path, None, &["status", "--porcelain"])?.is_empty(),
            "a worktree tem alterações não commitadas; confirme com force para descartá-las"
        );
    }
    let mut git = command(repo, None);
    git.args(["worktree", "remove"]);
    if force {
        git.arg("--force");
    }
    git.arg("--").arg(path);
    output(git).map(drop)
}

/// Árvore do estado atual, montada num índice temporário.
struct Snapshot {
    tree: String,
    head: Option<String>,
    index: PathBuf,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.index);
    }
}

fn snapshot(dir: &Path, tmp: &Path) -> Result<Snapshot> {
    ensure!(toplevel(dir).is_some(), "não é um repositório Git");
    fs::create_dir_all(tmp)?;
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let mut snapshot = Snapshot {
        tree: String::new(),
        head: run(dir, None, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok(),
        index: tmp.join(format!("tmp-index-{}-{nanos:x}", std::process::id())),
    };
    let index = Some(snapshot.index.as_path());
    if snapshot.head.is_some() {
        run(dir, index, &["read-tree", "HEAD"])?;
    }
    run(dir, index, &["add", "-A"])?;
    snapshot.tree = run(dir, index, &["write-tree"])?;
    Ok(snapshot)
}

fn check_thread(thread: &str) -> Result<()> {
    ensure!(
        !thread.is_empty()
            && thread
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "thread inválida: {thread}"
    );
    Ok(())
}

/// Em ordem de turno.
pub fn checkpoints(dir: &Path, thread: &str) -> Result<Vec<Checkpoint>> {
    check_thread(thread)?;
    let list = run(
        dir,
        None,
        &[
            "for-each-ref",
            "--format=%(refname:lstrip=4) %(objectname) %(committerdate:unix)",
            &format!("{REFS}/{thread}/"),
        ],
    )?;
    let mut all: Vec<Checkpoint> = list
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            Some(Checkpoint {
                turn: fields.next()?.parse().ok()?,
                commit: fields.next()?.to_owned(),
                created_at: fields.next()?.parse().ok()?,
            })
        })
        .collect();
    all.sort_by_key(|c| c.turn);
    Ok(all)
}

fn find(dir: &Path, thread: &str, turn: u32) -> Result<Checkpoint> {
    checkpoints(dir, thread)?
        .into_iter()
        .find(|c| c.turn == turn)
        .with_context(|| format!("checkpoint {turn} não encontrado"))
}

fn record(dir: &Path, thread: &str, snapshot: &Snapshot) -> Result<Checkpoint> {
    let turn = checkpoints(dir, thread)?.last().map_or(1, |c| c.turn + 1);
    let mut git = command(dir, None);
    // Identidade própria: funciona sem user.name e não se passa pelo usuário.
    for role in ["AUTHOR", "COMMITTER"] {
        git.env(format!("GIT_{role}_NAME"), "Flux")
            .env(format!("GIT_{role}_EMAIL"), "flux@localhost");
    }
    git.args(["commit-tree", &snapshot.tree, "-m"])
        .arg(format!("flux checkpoint {thread} turn {turn}"));
    if let Some(head) = &snapshot.head {
        git.args(["-p", head]);
    }
    let commit = String::from_utf8_lossy(&output(git)?).trim().to_owned();
    let name = format!("{REFS}/{thread}/{turn}");
    // Valor antigo vazio: nunca sobrescreve um checkpoint existente.
    run(dir, None, &["update-ref", &name, &commit, ""])?;
    find(dir, thread, turn)
}

/// Cria o próximo checkpoint e aplica a retenção.
pub fn checkpoint(
    dir: &Path,
    tmp: &Path,
    thread: &str,
    keep: usize,
    max_age: Duration,
) -> Result<Checkpoint> {
    check_thread(thread)?;
    let created = record(dir, thread, &snapshot(dir, tmp)?)?;
    let all = checkpoints(dir, thread)?;
    let oldest = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .saturating_sub(max_age)
        .as_secs();
    let excess = all.len().saturating_sub(keep.max(1));
    for (position, old) in all.iter().enumerate() {
        if old.turn != created.turn && (position < excess || old.created_at < oldest) {
            run(
                dir,
                None,
                &["update-ref", "-d", &format!("{REFS}/{thread}/{}", old.turn)],
            )?;
        }
    }
    Ok(created)
}

/// Apaga os checkpoints de uma thread excluída.
pub fn forget(dir: &Path, thread: &str) -> Result<()> {
    for old in checkpoints(dir, thread)? {
        run(
            dir,
            None,
            &["update-ref", "-d", &format!("{REFS}/{thread}/{}", old.turn)],
        )?;
    }
    Ok(())
}

fn diff(dir: &Path, from: Option<&str>, to: &str) -> Result<Diff> {
    let empty;
    let from = match from {
        Some(from) => from,
        None => {
            // Árvore vazia no formato de hash do repositório.
            empty = run(dir, None, &["hash-object", "-t", "tree", "/dev/null"])?;
            &empty
        }
    };
    let mut git = command(dir, None);
    git.args([
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        from,
        to,
        "--",
    ]);
    let mut patch = output(git)?;
    let truncated = patch.len() > MAX_DIFF;
    patch.truncate(MAX_DIFF);
    Ok(Diff {
        patch: String::from_utf8_lossy(&patch).into_owned(),
        truncated,
    })
}

/// Estado atual, incluindo arquivos novos, contra o `HEAD`.
pub fn diff_working(dir: &Path, tmp: &Path) -> Result<Diff> {
    let now = snapshot(dir, tmp)?;
    diff(dir, now.head.as_deref(), &now.tree)
}

/// O que mudou num turno: contra o checkpoint anterior, ou o `HEAD` no primeiro.
pub fn diff_turn(dir: &Path, thread: &str, turn: u32) -> Result<Diff> {
    let all = checkpoints(dir, thread)?;
    let at = all
        .iter()
        .position(|c| c.turn == turn)
        .with_context(|| format!("checkpoint {turn} não encontrado"))?;
    let commit = &all[at].commit;
    let previous = match at.checked_sub(1) {
        Some(before) => Some(all[before].commit.clone()),
        None => run(
            dir,
            None,
            &["rev-parse", "--verify", "--quiet", &format!("{commit}^")],
        )
        .ok(),
    };
    diff(dir, previous.as_deref(), commit)
}

/// Devolve os arquivos ao checkpoint e retorna o de segurança criado antes.
pub fn rollback(dir: &Path, tmp: &Path, thread: &str, turn: u32) -> Result<Checkpoint> {
    let target = find(dir, thread, turn)?;
    let root = toplevel(dir).context("não é um repositório Git")?;
    let now = snapshot(&root, tmp)?;

    // Arquivos ignorados não entram no checkpoint de segurança: não sobrescrever.
    let mut git = command(&root, None);
    git.args([
        "diff",
        "--name-only",
        "--no-renames",
        "--diff-filter=A",
        "-z",
        &now.tree,
        &target.commit,
        "--",
    ]);
    let at_risk: Vec<String> = output(git)?
        .split(|&b| b == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .filter(|name| fs::symlink_metadata(root.join(name)).is_ok_and(|m| !m.is_dir()))
        .collect();
    ensure!(
        at_risk.is_empty(),
        "a reversão sobrescreveria arquivos ignorados pelo Git: {}",
        at_risk.join(", ")
    );

    let safety = record(&root, thread, &now)?;
    let index = Some(now.index.as_path());
    run(
        &root,
        index,
        &["read-tree", "--reset", "-u", &target.commit],
    )?;
    Ok(safety)
}
