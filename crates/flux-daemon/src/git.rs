//! Git pela CLI, sempre com vetor de argumentos. Checkpoints não tocam no
//! índice, no `HEAD` nem no histórico do usuário.
use flux_protocol::os::Canonical as _;

use flux_protocol::{tr, trf};
use std::{
    collections::BTreeSet,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{Checkpoint, Diff, FileChange, FileContent, WorkspaceStatus};

/// Cabe num frame mesmo depois do escape JSON.
const MAX_DIFF: usize = 4 * 1024 * 1024;
const MAX_LIST_FILES: usize = 2_000;
const REFS: &str = "refs/flux/checkpoints";
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) fn command(dir: &Path, index: Option<&Path>) -> Command {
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
    // O `status` periódico não pode disputar o `index.lock` com o usuário.
    git.env("GIT_OPTIONAL_LOCKS", "0");
    if let Some(index) = index {
        git.env("GIT_INDEX_FILE", index);
    }
    git.arg("-C").arg(dir);
    git
}

fn output(mut git: Command) -> Result<Vec<u8>> {
    let out = git.output().context(tr!("executar o git", "run git"))?;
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
/// Diretório `.git` compartilhado: igual em todas as worktrees do mesmo repositório.
pub fn common_dir(dir: &Path) -> Option<PathBuf> {
    let shown = run(dir, None, &["rev-parse", "--git-common-dir"]).ok()?;
    dir.join(shown).canonical().ok()
}

pub fn current_branch(dir: &Path) -> Option<String> {
    run(dir, None, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok()
}

pub fn add_worktree(repo: &Path, path: &Path, branch: &str, base: Option<&str>) -> Result<()> {
    ensure!(
        !branch.starts_with('-'),
        trf!(
            "nome de branch inválido: {branch}",
            "invalid branch name: {branch}"
        )
    );
    run(repo, None, &["check-ref-format", "--branch", branch]).with_context(|| {
        trf!(
            "nome de branch inválido: {branch}",
            "invalid branch name: {branch}"
        )
    })?;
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
    .with_context(|| trf!("base sem commit: {base}", "base without a commit: {base}"))?;
    let mut git = command(repo, None);
    git.args(["worktree", "add", "--quiet", "-b", branch, "--"])
        .arg(path)
        .arg(commit);
    output(git).map(drop)
}

/// Branches locais, cada uma com a worktree que já a usa (o Git não a abre em duas pastas).
pub fn local_branches(repo: &Path) -> Result<Vec<(String, Option<String>)>> {
    Ok(run(
        repo,
        None,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:lstrip=2)%09%(worktreepath)",
            "refs/heads",
        ],
    )?
    .lines()
    .filter(|line| !line.is_empty())
    .map(|line| {
        let (name, path) = line.split_once('\t').unwrap_or((line, ""));
        (name.to_owned(), (!path.is_empty()).then(|| path.to_owned()))
    })
    .collect())
}

/// As locais e, depois delas, as que só existem num remoto (`origin/nome`).
pub fn branches(repo: &Path) -> Result<Vec<(String, Option<String>)>> {
    let mut all = local_branches(repo)?;
    let remotes = run(
        repo,
        None,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:lstrip=2)%09%(refname:lstrip=3)%09%(symref)",
            "refs/remotes",
        ],
    )?;
    let only_remote: Vec<_> = remotes
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let (full, short) = (fields.next()?, fields.next()?);
            // `origin/HEAD` só aponta para outra branch.
            let alias = fields.next().is_some_and(|target| !target.is_empty());
            (!alias && all.iter().all(|(local, _)| local != short)).then(|| (full.to_owned(), None))
        })
        .collect();
    all.extend(only_remote);
    Ok(all)
}

/// Atualiza o que se conhece dos remotos. Sem rede ou sem acesso, fica como estava.
pub fn fetch(repo: &Path) {
    let mut git = command(repo, None);
    git.args(["fetch", "--all", "--prune", "--quiet"])
        // Ninguém vai responder a um pedido de senha.
        .env("SSH_ASKPASS_REQUIRE", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = git.spawn() else {
        return;
    };
    let deadline = Instant::now() + FETCH_TIMEOUT;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// O nome local de `branch`. Uma que só existe no remoto (`origin/nome`) ganha a local que a
/// acompanha.
pub fn local_name(repo: &Path, branch: &str) -> Result<String> {
    let exists =
        |reference: &str| run(repo, None, &["show-ref", "--verify", "--quiet", reference]).is_ok();
    let remote = format!("refs/remotes/{branch}");
    if exists(&format!("refs/heads/{branch}")) || !exists(&remote) {
        return Ok(branch.to_owned());
    }
    let short = run(
        repo,
        None,
        &["for-each-ref", "--format=%(refname:lstrip=3)", &remote],
    )?;
    ensure!(
        !short.is_empty() && !short.starts_with('-'),
        trf!(
            "nome de branch inválido: {branch}",
            "invalid branch name: {branch}"
        )
    );
    if !exists(&format!("refs/heads/{short}")) {
        run(
            repo,
            None,
            &["branch", "--quiet", "--track", &short, &remote],
        )?;
    }
    Ok(short)
}

/// Sem arquivos modificados nem não rastreados. Erro do Git conta como suja.
pub fn is_clean(dir: &Path) -> bool {
    run(dir, None, &["status", "--porcelain"]).is_ok_and(|out| out.is_empty())
}

/// Solta a branch da pasta sem mexer nos arquivos.
pub fn detach(dir: &Path) -> Result<()> {
    run(dir, None, &["switch", "--quiet", "--detach"]).map(drop)
}

/// Worktree nova com uma branch que já existe e está livre.
pub fn add_worktree_at(repo: &Path, path: &Path, branch: &str) -> Result<()> {
    ensure!(
        !branch.starts_with('-'),
        trf!(
            "nome de branch inválido: {branch}",
            "invalid branch name: {branch}"
        )
    );
    let mut git = command(repo, None);
    git.args(["worktree", "add", "--quiet", "--"])
        .arg(path)
        .arg(branch);
    output(git).map(drop)
}

/// Troca a branch da pasta; o Git recusa se as mudanças locais fossem sobrescritas.
pub fn switch_branch(dir: &Path, branch: &str) -> Result<()> {
    ensure!(
        !branch.starts_with('-'),
        trf!(
            "nome de branch inválido: {branch}",
            "invalid branch name: {branch}"
        )
    );
    let branch = local_name(dir, branch)?;
    run(dir, None, &["switch", "--quiet", "--no-guess", &branch]).map(drop)
}

/// Arquivos `.env` de `dir` que o Git ignora.
pub fn ignored_env_files(dir: &Path) -> Result<Vec<String>> {
    Ok(
        untracked_ignored(dir, &["--exclude-standard", "--directory"])?
            .into_iter()
            // Pastas ignoradas inteiras (dependências, build) terminam em `/` e ficam de fora.
            .filter(|path| {
                let name = path.rsplit('/').next().unwrap_or_default();
                name == ".env" || name.starts_with(".env.")
            })
            .collect(),
    )
}

/// O que vai de `root` para uma worktree: o que o `.worktreeinclude` lista (e o Git
/// ignora) ou, sem ele, os `.env`. `dir` é a pasta examinada. Links ficam de fora.
pub fn local_files(dir: &Path, root: &Path) -> Result<Vec<String>> {
    let include = root.join(".worktreeinclude");
    let mut files = if include.is_file() {
        let from = format!("--exclude-from={}", include.display());
        let listed = untracked_ignored(dir, &[&from])?;
        only_ignored(dir, &listed)?
    } else {
        ignored_env_files(dir)?
    };
    files.retain(|file| !dir.join(file).is_symlink());
    Ok(files)
}

/// Dos caminhos dados, os que o Git ignora. A lista vai pela entrada padrão.
fn only_ignored(dir: &Path, paths: &[String]) -> Result<Vec<String>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut git = command(dir, None);
    git.args(["check-ignore", "-z", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = git.spawn().context(tr!("executar o git", "run git"))?;
    let mut stdin = child.stdin.take().context("stdin")?;
    let list = paths.join("\0");
    // Escreve em paralelo à leitura, para os dois canais não travarem um no outro.
    let writer = std::thread::spawn(move || stdin.write_all(list.as_bytes()));
    let out = child
        .wait_with_output()
        .context(tr!("executar o git", "run git"))?;
    writer.join().ok().context("stdin")??;
    // Código 1: nenhum deles é ignorado.
    ensure!(
        matches!(out.status.code(), Some(0 | 1)),
        "git: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(split_paths(&String::from_utf8_lossy(&out.stdout)))
}

fn untracked_ignored(dir: &Path, rules: &[&str]) -> Result<Vec<String>> {
    let mut args = vec!["ls-files", "-z", "--others", "--ignored"];
    args.extend(rules);
    Ok(split_paths(&run(dir, None, &args)?))
}

fn split_paths(list: &str) -> Vec<String> {
    list.split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `HEAD` atual do diretório, ou `None` fora de um repositório/commit.
pub fn head(dir: &Path) -> Option<String> {
    run(dir, None, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok()
}

/// Último commit de uma branch local, sem aceitar resolução para uma tag homônima.
pub fn branch_head(dir: &Path, branch: &str) -> Option<String> {
    run(
        dir,
        None,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .ok()
}

/// Worktree temporária com alterações locais (inclui ignorados e commits novos)?
pub fn worktree_dirty(dir: &Path, base: Option<&str>) -> Result<bool> {
    let mut git = command(dir, None);
    git.args(["status", "--porcelain=v1", "-uall", "--ignored=matching"]);
    if !output(git)?.is_empty() {
        return Ok(true);
    }
    if let Some(base) = base
        && head(dir).as_deref() != Some(base)
    {
        return Ok(true);
    }
    Ok(false)
}

/// Remove uma worktree temporária limpa; recusa (`false`) se houver alterações locais.
/// Sem base conhecida, preserva para não descartar commits antigos.
pub fn cleanup_temp_worktree(dir: &Path, base: Option<&str>) -> Result<bool> {
    if !dir.exists() {
        return Ok(true);
    }
    let Some(base) = base else {
        return Ok(false);
    };
    if worktree_dirty(dir, Some(base))? {
        return Ok(false);
    }
    let mut git = command(dir, None);
    git.args(["worktree", "remove", "--"]).arg(dir);
    output(git)?;
    Ok(true)
}

/// Sem `force`, recusa arquivos modificados ou não rastreados. A branch fica.
pub fn remove_worktree(repo: &Path, path: &Path, force: bool) -> Result<()> {
    if !path.exists() {
        return run(repo, None, &["worktree", "prune"]).map(drop);
    }
    if !force {
        ensure!(
            run(path, None, &["status", "--porcelain"])?.is_empty(),
            tr!(
                "a worktree tem alterações não commitadas; confirme com force para descartá-las",
                "the worktree has uncommitted changes; confirm with force to discard them"
            )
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

/// Com `warm`, parte de uma cópia do índice real: o `add` só relê o que mudou.
fn snapshot(dir: &Path, tmp: &Path, warm: bool) -> Result<Snapshot> {
    ensure!(
        toplevel(dir).is_some(),
        tr!("não é um repositório Git", "not a Git repository")
    );
    fs::create_dir_all(tmp)?;
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let mut snapshot = Snapshot {
        tree: String::new(),
        head: run(dir, None, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok(),
        index: tmp.join(format!("tmp-index-{}-{nanos:x}", std::process::id())),
    };
    let index = Some(snapshot.index.as_path());
    if !(warm && copy_index(dir, &snapshot.index)) && snapshot.head.is_some() {
        run(dir, index, &["read-tree", "HEAD"])?;
    }
    run(dir, index, &["add", "-A"])?;
    snapshot.tree = run(dir, index, &["write-tree"])?;
    Ok(snapshot)
}

fn copy_index(dir: &Path, to: &Path) -> bool {
    let Ok(real) = run(dir, None, &["rev-parse", "--git-path", "index"]) else {
        return false;
    };
    let real = dir.join(real);
    // O Git compara datas com a do índice: a cópia precisa manter a original.
    let copy = || -> std::io::Result<()> {
        let modified = fs::metadata(&real)?.modified()?;
        fs::copy(&real, to)?;
        fs::File::options()
            .write(true)
            .open(to)?
            .set_modified(modified)
    };
    copy().is_ok()
}

fn check_thread(thread: &str) -> Result<()> {
    ensure!(
        !thread.is_empty()
            && thread
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        trf!("thread inválida: {thread}", "invalid thread: {thread}")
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
        .with_context(|| {
            trf!(
                "checkpoint {turn} não encontrado",
                "checkpoint {turn} not found"
            )
        })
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
    let created = record(dir, thread, &snapshot(dir, tmp, false)?)?;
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

fn diff(dir: &Path, from: Option<&str>, to: &str, paths: &[&str]) -> Result<Diff> {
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
    git.env("GIT_LITERAL_PATHSPECS", "1").args(paths);
    let mut patch = output(git)?;
    let truncated = patch.len() > MAX_DIFF;
    patch.truncate(MAX_DIFF);
    Ok(Diff {
        patch: String::from_utf8_lossy(&patch).into_owned(),
        truncated,
    })
}

/// Commits que não estão em nenhum remoto.
struct Unpushed {
    /// Último commit já enviado na linha da branch; ausente se nada foi.
    base: Option<String>,
    paths: BTreeSet<String>,
    commits: usize,
}

fn unpushed(dir: &Path) -> Option<Unpushed> {
    // Sem remoto não há como saber o que foi enviado.
    let remotes = run(dir, None, &["for-each-ref", "--count=1", "refs/remotes"]).ok()?;
    if remotes.is_empty() {
        return None;
    }
    let local = ["HEAD", "--not", "--remotes"];
    let list = |first: &[&str]| run(dir, None, &[first, &local[..]].concat()).ok();
    let chain = list(&["rev-list", "--first-parent"])?;
    let oldest = chain.lines().last()?;
    let parent = format!("{oldest}^");
    let base = run(dir, None, &["rev-parse", "--verify", "--quiet", &parent]).ok();
    let commits = list(&["rev-list", "--count"])?.parse().ok()?;
    // Merges ficam de fora: trazer a main não torna os arquivos dela pendentes.
    let names = list(&[
        "log",
        "--no-merges",
        "--no-renames",
        "--name-only",
        "--pretty=format:",
        "-z",
    ])?;
    let paths = names
        .split('\0')
        .map(|name| name.trim_start_matches('\n'))
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    Some(Unpushed {
        base,
        paths,
        commits,
    })
}

/// O que ainda não foi enviado: commits locais e working tree, com arquivos novos
/// (opcionalmente filtrado por arquivo). Sem commits locais, é o diff contra o `HEAD`.
pub fn diff_working(dir: &Path, tmp: &Path, path: Option<&str>) -> Result<Diff> {
    let now = snapshot(dir, tmp, true)?;
    let pending = unpushed(dir);
    let base = match &pending {
        Some(pending) => pending.base.as_deref(),
        None => now.head.as_deref(),
    };
    let mut paths: Vec<&str> = path.into_iter().collect();
    let changed;
    if let (None, Some(pending)) = (path, &pending) {
        changed = status(dir)?.changes;
        paths = changed.iter().map(|c| c.path.as_str()).collect();
        paths.extend(pending.paths.iter().map(String::as_str));
        // Lista vazia mostraria o repositório inteiro.
        if paths.is_empty() {
            return Ok(Diff {
                patch: String::new(),
                truncated: false,
            });
        }
    }
    diff(dir, base, &now.tree, &paths)
}

/// O que mudou num turno: contra o checkpoint anterior, ou o `HEAD` no primeiro.
pub fn diff_turn(dir: &Path, thread: &str, turn: u32) -> Result<Diff> {
    let all = checkpoints(dir, thread)?;
    let at = all.iter().position(|c| c.turn == turn).with_context(|| {
        trf!(
            "checkpoint {turn} não encontrado",
            "checkpoint {turn} not found"
        )
    })?;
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
    diff(dir, previous.as_deref(), commit, &[])
}

/// Devolve os arquivos ao checkpoint e retorna o de segurança criado antes.
pub fn rollback(dir: &Path, tmp: &Path, thread: &str, turn: u32) -> Result<Checkpoint> {
    let target = find(dir, thread, turn)?;
    let root = toplevel(dir).context(tr!("não é um repositório Git", "not a Git repository"))?;
    let now = snapshot(&root, tmp, false)?;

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
        trf!(
            "a reversão sobrescreveria arquivos ignorados pelo Git: {}",
            "reverting would overwrite files ignored by Git: {}",
            at_risk.join(", ")
        )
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

/// Lista alterações do working tree (`git status --porcelain=v1 -uall`) e a branch atual.
pub fn status(dir: &Path) -> Result<WorkspaceStatus> {
    if toplevel(dir).is_none() {
        return Ok(WorkspaceStatus::default());
    }
    let branch = current_branch(dir);
    let mut git = command(dir, None);
    git.args(["status", "--porcelain=v1", "-uall", "-z"]);
    let raw = output(git)?;
    let mut changes = Vec::new();
    let mut parts = raw.split(|&b| b == 0).filter(|s| !s.is_empty());
    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let x = entry[0] as char;
        let y = entry[1] as char;
        let path = String::from_utf8_lossy(&entry[3..]).into_owned();
        if matches!(x, 'R' | 'C') {
            // No formato `-z`, rename/copy traz o caminho original no próximo registro.
            let _ = parts.next();
        }
        let code = if x == '?' || y == '?' {
            "?"
        } else if x == 'U' || y == 'U' || matches!((x, y), ('A', 'A') | ('D', 'D')) {
            "U"
        } else if x == 'D' || y == 'D' {
            "D"
        } else if x == 'A' || y == 'A' {
            "A"
        } else if x == 'R' || y == 'R' {
            "R"
        } else {
            "M"
        };
        changes.push(FileChange {
            path,
            status: code.to_owned(),
            unpushed: false,
        });
    }
    let mut unpushed_commits = 0;
    if let Some(pending) = unpushed(dir) {
        unpushed_commits = pending.commits;
        let base = match pending.base {
            Some(base) => base,
            None => run(dir, None, &["hash-object", "-t", "tree", "/dev/null"])?,
        };
        let names = run(
            dir,
            None,
            &["diff", "--no-renames", "--name-status", "-z", &base, "HEAD"],
        )?;
        let uncommitted: BTreeSet<String> = changes.iter().map(|c| c.path.clone()).collect();
        let mut parts = names.split('\0');
        while let (Some(code), Some(path)) = (parts.next(), parts.next()) {
            if pending.paths.contains(path) && !uncommitted.contains(path) {
                changes.push(FileChange {
                    path: path.to_owned(),
                    status: code.to_owned(),
                    unpushed: true,
                });
            }
        }
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(WorkspaceStatus {
        agent: None,
        branch,
        changes,
        unpushed_commits,
    })
}

/// Commit em que a branch atual saiu da principal.
fn branch_base(dir: &Path) -> Option<String> {
    let name = crate::forge::default_branch(dir, Some("origin"))?;
    // A do remoto vem antes: a local costuma estar atrasada.
    [
        format!("refs/remotes/origin/{name}"),
        format!("refs/heads/{name}"),
    ]
    .iter()
    .find_map(|other| run(dir, None, &["merge-base", "HEAD", other]).ok())
}

/// Tudo o que a branch mudou em relação à principal, enviado ou não. Sem uma
/// principal para comparar, vale o que está pendente.
pub fn branch_status(dir: &Path) -> Result<WorkspaceStatus> {
    let mut status = status(dir)?;
    let Some(base) = branch_base(dir) else {
        return Ok(status);
    };
    let names = run(
        dir,
        None,
        &["diff", "--no-renames", "--name-status", "-z", &base],
    )?;
    status.changes.retain(|change| change.status == "?");
    let mut parts = names.split('\0');
    while let (Some(code), Some(path)) = (parts.next(), parts.next()) {
        status.changes.push(FileChange {
            path: path.to_owned(),
            status: code.to_owned(),
            unpushed: false,
        });
    }
    status.changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(status)
}

/// Diff da branch desde que saiu da principal, com o que ainda não tem commit.
pub fn diff_branch(dir: &Path, tmp: &Path, path: Option<&str>) -> Result<Diff> {
    let Some(base) = branch_base(dir) else {
        return diff_working(dir, tmp, path);
    };
    let now = snapshot(dir, tmp, true)?;
    let paths: Vec<&str> = path.into_iter().collect();
    diff(dir, Some(&base), &now.tree, &paths)
}

/// Lista arquivos do workspace (respeitando `.gitignore` em repositórios Git).
pub fn list_files(dir: &Path) -> Result<Vec<String>> {
    if toplevel(dir).is_some() {
        let mut git = command(dir, None);
        git.args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ]);
        let raw = output(git)?;
        let mut files: Vec<String> = raw
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .take(MAX_LIST_FILES)
            .collect();
        files.sort();
        files.dedup();
        return Ok(files);
    }
    let mut out = Vec::new();
    walk_plain(dir, dir, 4, &mut out);
    out.sort();
    Ok(out)
}

fn walk_plain(root: &Path, dir: &Path, depth: u8, out: &mut Vec<String>) {
    if depth == 0 || out.len() >= MAX_LIST_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_LIST_FILES {
            break;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(name_str.as_ref(), ".git" | "target" | "node_modules") {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            walk_plain(root, &path, depth - 1, out);
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().into_owned());
        }
    }
}

/// Lê um arquivo relativo garantindo estritamente que permanece dentro de `dir`.
pub fn read_file_safe(dir: &Path, rel: &str) -> Result<FileContent> {
    crate::files::read_file_safe(dir, rel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn reads_files_safely_and_blocks_traversal() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("hello.txt"), "oi flux\n").unwrap();

        let ok = read_file_safe(dir.path(), "hello.txt").unwrap();
        assert_eq!(ok.content, "oi flux\n");
        assert!(!ok.binary);
        assert!(!ok.truncated);

        assert!(read_file_safe(dir.path(), "../etc/passwd").is_err());
        assert!(read_file_safe(dir.path(), "/etc/passwd").is_err());
    }

    #[test]
    fn remote_branches_are_listed_and_followed_when_chosen() {
        let dir = tempdir().unwrap();
        let (origin, clone) = (dir.path().join("origin"), dir.path().join("clone"));
        fs::create_dir(&origin).unwrap();
        let git = |at: &Path, args: &[&str]| run(at, None, args).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        git(&origin, &["config", "user.name", "t"]);
        git(&origin, &["config", "user.email", "t@t"]);
        git(&origin, &["commit", "-q", "--allow-empty", "-m", "um"]);
        git(dir.path(), &["clone", "-q", "origin", "clone"]);
        // Criada depois do clone: só aparece após buscar.
        git(&origin, &["branch", "feat/nova"]);

        let names = || -> Vec<String> {
            branches(&clone)
                .unwrap()
                .into_iter()
                .map(|(name, _)| name)
                .collect()
        };
        assert_eq!(names(), ["main"]);
        fetch(&clone);
        assert_eq!(names(), ["main", "origin/feat/nova"]);

        switch_branch(&clone, "origin/feat/nova").unwrap();
        assert_eq!(current_branch(&clone).as_deref(), Some("feat/nova"));
        assert_eq!(names().len(), 2);
        assert!(!names().contains(&"origin/feat/nova".to_owned()));

        // Apagada no remoto, some da lista de remotas; a local continua.
        git(&origin, &["branch", "-q", "-D", "feat/nova"]);
        git(&origin, &["branch", "outra"]);
        fetch(&clone);
        assert!(names().contains(&"origin/outra".to_owned()));
        git(&origin, &["branch", "-q", "-D", "outra"]);
        fetch(&clone);
        assert!(!names().contains(&"origin/outra".to_owned()));
    }
}
