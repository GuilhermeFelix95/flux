//! `project.*` e `workspace.*`: registro no SQLite sobre as operações do Git.

use flux_protocol::{tr, trf};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{Project, Workspace};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{config::Workspaces as Settings, files, git};

/// Outra pasta que está com a branch aberta.
pub(crate) fn holder(folder: &Path, branch: &str) -> Option<PathBuf> {
    if git::current_branch(folder).as_deref() == Some(branch) {
        return None;
    }
    git::local_branches(folder)
        .ok()?
        .into_iter()
        .find(|(name, _)| name == branch)
        .and_then(|(_, path)| path.map(PathBuf::from))
}

/// Leva os arquivos locais (`.env` ou `.worktreeinclude`) para a worktree nova.
/// Falha só vira aviso: a worktree continua utilizável.
fn copy_local_files(root: &Path, target: &Path) {
    let files = match git::local_files(root, root) {
        Ok(files) => files,
        Err(error) => return eprintln!("flux-daemon: arquivos locais não copiados: {error:#}"),
    };
    for file in files {
        let to = target.join(&file);
        if to.exists() {
            continue;
        }
        let copied = to
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::copy(root.join(&file), &to));
        if let Err(error) = copied {
            eprintln!("flux-daemon: {file} não copiado: {error}");
        }
    }
}

/// Algum arquivo local da worktree difere do original e se perderia com ela.
fn local_files_changed(root: &Path, worktree: &Path) -> Result<bool> {
    let mut files = git::local_files(worktree, root)?;
    files.extend(git::ignored_env_files(worktree)?);
    Ok(files.iter().any(|file| {
        let original = std::fs::read(root.join(file)).ok();
        original.is_none() || std::fs::read(worktree.join(file)).ok() != original
    }))
}

pub struct Service<'a> {
    pub db: &'a Connection,
    pub settings: &'a Settings,
    pub worktrees: PathBuf,
    pub tmp: PathBuf,
}

#[derive(Deserialize)]
struct Create {
    project_id: String,
    name: String,
    use_worktree: Option<bool>,
    base_branch: Option<String>,
    /// Vazio cria `flux/<slug>`.
    branch: Option<String>,
    /// `branch` já existe: a worktree a abre em vez de criar.
    #[serde(skip)]
    existing: bool,
}

#[derive(Deserialize)]
struct Target {
    workspace_id: String,
    #[serde(default)]
    force: bool,
    thread_id: Option<String>,
    turn: Option<u32>,
    path: Option<String>,
    content: Option<String>,
    expected_version: Option<String>,
    #[serde(default)]
    create_new: bool,
}

const WORKSPACE: &str = "SELECT id, project_id, name, branch, path, is_worktree FROM workspaces";

fn workspace_row(row: &Row) -> rusqlite::Result<Workspace> {
    Ok(Workspace {
        id: row.get(0)?,
        project_id: row.get(1)?,
        name: row.get(2)?,
        branch: row.get(3)?,
        path: row.get(4)?,
        is_worktree: row.get(5)?,
    })
}

fn new_id(prefix: &str) -> Result<String> {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    Ok(format!("{prefix}_{nanos:x}"))
}

fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?)
}

fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .context(tr!("caminho não é UTF-8", "path is not UTF-8"))
}

/// Vira nome de diretório: nada de separadores nem `..`.
fn slug(name: &str) -> Result<String> {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-');
    ensure!(
        (1..=80).contains(&slug.len()),
        trf!(
            "nome de workspace inválido: {name}",
            "invalid workspace name: {name}"
        )
    );
    Ok(slug.to_owned())
}

pub fn find(db: &Connection, id: &str) -> Result<Workspace> {
    db.query_row(&format!("{WORKSPACE} WHERE id = ?1"), [id], workspace_row)
        .optional()?
        .with_context(|| {
            trf!(
                "workspace não encontrado: {id}",
                "workspace not found: {id}"
            )
        })
}

pub(crate) fn main_for_project(db: &Connection, project_id: &str) -> Result<Workspace> {
    db.query_row(
        &format!(
            "{WORKSPACE} WHERE project_id = ?1 AND NOT is_worktree ORDER BY created_at, id LIMIT 1"
        ),
        [project_id],
        workspace_row,
    )
    .optional()?
    .with_context(|| {
        trf!(
            "workspace principal não encontrado para o projeto: {project_id}",
            "main workspace not found for the project: {project_id}"
        )
    })
}

pub(crate) fn project_root(db: &Connection, id: &str) -> Result<PathBuf> {
    db.query_row("SELECT root_path FROM projects WHERE id = ?1", [id], |r| {
        r.get::<_, String>(0)
    })
    .optional()?
    .map(PathBuf::from)
    .with_context(|| trf!("projeto não encontrado: {id}", "project not found: {id}"))
}

/// Confere que uma thread existente pertence ao workspace pedido; thread de subagente sem
/// registro em `agent_threads` também falha (fail-closed).
fn validate_thread_workspace(db: &Connection, workspace_id: &str, thread_id: &str) -> Result<()> {
    let owner: Option<String> = db
        .query_row(
            "SELECT workspace_id FROM agent_threads WHERE id = ?1",
            [thread_id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(owner) = owner {
        ensure!(
            owner == workspace_id,
            trf!(
                "thread {thread_id} não pertence ao workspace {workspace_id}",
                "thread {thread_id} does not belong to workspace {workspace_id}"
            )
        );
        return Ok(());
    }
    let is_subagent: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM subagents WHERE child_thread_id = ?1)",
        [thread_id],
        |row| row.get::<_, i64>(0),
    )? != 0;
    ensure!(
        !is_subagent,
        trf!(
            "thread de subagente sem registro de workspace: {thread_id}",
            "subagent thread without a workspace record: {thread_id}"
        )
    );
    Ok(())
}

struct ScopedWorktree {
    path: PathBuf,
    present: bool,
}

/// Worktree de uma conversa de subagente. `Ok(None)` para conversa comum; corrupção de
/// metadados ou path fora do diretório gerenciado falham fechado. Worktree ausente é
/// sinalizada (`present = false`) para leitura de refs compartilhadas, nunca para escrita.
fn subagent_worktree(
    db: &Connection,
    workspace: &Workspace,
    worktrees: &Path,
    thread_id: &str,
) -> Result<Option<ScopedWorktree>> {
    let Some(raw) = db
        .query_row(
            "SELECT info FROM subagents WHERE child_thread_id = ?1",
            [thread_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let info: flux_protocol::SubagentInfo = serde_json::from_str(&raw).context(tr!(
        "metadados do subagente inválidos",
        "invalid subagent metadata"
    ))?;
    if info.isolation != "worktree" {
        return Ok(None);
    }
    let path = PathBuf::from(info.worktree_path.context(tr!(
        "conversa em worktree sem caminho registrado",
        "worktree chat without a recorded path"
    ))?);
    let main = dunce::canonicalize(&workspace.path).with_context(|| {
        trf!(
            "workspace principal indisponível: {}",
            "main workspace unavailable: {}",
            workspace.path
        )
    })?;
    if path.exists() {
        let root = dunce::canonicalize(worktrees).with_context(|| {
            trf!(
                "diretório de worktrees indisponível: {}",
                "worktrees directory unavailable: {}",
                worktrees.display()
            )
        })?;
        let canonical = dunce::canonicalize(&path).with_context(|| {
            trf!(
                "worktree do subagente inacessível: {}",
                "subagent worktree not accessible: {}",
                path.display()
            )
        })?;
        ensure!(
            canonical.is_dir() && canonical.starts_with(&root),
            trf!(
                "worktree do subagente fora do diretório gerenciado: {}",
                "subagent worktree outside the managed directory: {}",
                canonical.display()
            )
        );
        ensure!(
            canonical != main,
            trf!(
                "worktree do subagente aponta para o workspace principal: {}",
                "subagent worktree points to the main workspace: {}",
                canonical.display()
            )
        );
        ensure!(
            git::toplevel(&canonical)
                .and_then(|top| dunce::canonicalize(top).ok())
                .as_deref()
                == Some(canonical.as_path()),
            trf!(
                "caminho do subagente não é a raiz de uma worktree Git: {}",
                "subagent path is not the root of a Git worktree: {}",
                canonical.display()
            )
        );
        Ok(Some(ScopedWorktree {
            path: canonical,
            present: true,
        }))
    } else {
        // Caminho ainda precisa ser absoluto, gerenciado e diferente do workspace principal.
        ensure!(
            path.is_absolute()
                && !path
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                && path.starts_with(worktrees),
            trf!(
                "worktree do subagente fora do diretório gerenciado: {}",
                "subagent worktree outside the managed directory: {}",
                path.display()
            )
        );
        ensure!(
            path != Path::new(&workspace.path),
            trf!(
                "worktree do subagente aponta para o workspace principal: {}",
                "subagent worktree points to the main workspace: {}",
                path.display()
            )
        );
        Ok(Some(ScopedWorktree {
            path,
            present: false,
        }))
    }
}

fn insert(db: &Connection, workspace: &Workspace) -> Result<()> {
    db.execute(
        "INSERT INTO workspaces (id, project_id, name, branch, path, is_worktree, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
        params![
            workspace.id,
            workspace.project_id,
            workspace.name,
            workspace.branch,
            workspace.path,
            workspace.is_worktree,
            now()?
        ],
    )?;
    Ok(())
}

impl Service<'_> {
    pub fn call(&self, method: &str, params: Value) -> Result<Value> {
        let value = match method {
            "project.list" => serde_json::to_value(self.projects()?)?,
            "project.add" => {
                let path = params["path"]
                    .as_str()
                    .context(tr!("faltou path", "missing path"))?;
                serde_json::to_value(self.add_project(Path::new(path))?)?
            }
            "project.remove" => {
                self.remove_project(
                    params["project_id"]
                        .as_str()
                        .context(tr!("faltou project_id", "missing project_id"))?,
                    params["force"].as_bool().unwrap_or(false),
                )?;
                json!({})
            }
            "workspace.list" => {
                let mut list = self.workspaces()?;
                // A branch atual vem do Git; a gravada é a da criação.
                for workspace in &mut list {
                    let path = Path::new(&workspace.path);
                    if path.is_dir() {
                        workspace.branch = git::current_branch(path);
                    }
                }
                serde_json::to_value(list)?
            }
            "workspace.branches" => {
                let id = params["project_id"]
                    .as_str()
                    .context(tr!("faltou project_id", "missing project_id"))?;
                let root = project_root(self.db, id)?;
                let mut branches = match git::toplevel(&root) {
                    Some(_) => git::branches(&root)?,
                    None => Vec::new(),
                };
                // Presa numa worktree do Flux sem alterações: a troca a libera.
                for (_, path) in &mut branches {
                    if path
                        .as_deref()
                        .is_some_and(|p| self.releasable(Path::new(p)))
                    {
                        *path = None;
                    }
                }
                serde_json::to_value(branches)?
            }
            "workspace.switch_branch" => {
                let id = params["workspace_id"]
                    .as_str()
                    .context(tr!("faltou workspace_id", "missing workspace_id"))?;
                let branch = params["branch"]
                    .as_str()
                    .context(tr!("faltou branch", "missing branch"))?;
                let mut workspace = find(self.db, id)?;
                let folder = Path::new(&workspace.path);
                let holder = holder(folder, branch).filter(|path| self.releasable(path));
                if let Some(holder) = &holder {
                    git::detach(holder)?;
                }
                if let Err(error) = git::switch_branch(folder, branch) {
                    // A troca falhou: a worktree volta a ficar com a branch.
                    if let Some(holder) = &holder {
                        git::switch_branch(holder, branch)?;
                    }
                    return Err(error);
                }
                workspace.branch = git::current_branch(Path::new(&workspace.path));
                serde_json::to_value(workspace)?
            }
            "workspace.create" => {
                serde_json::to_value(self.create(serde_json::from_value(params)?)?)?
            }
            _ => self.on_workspace(method, serde_json::from_value(params)?)?,
        };
        Ok(value)
    }

    /// Só worktrees criadas pelo Flux e sem alterações cedem a branch; pastas do
    /// usuário nunca são mexidas.
    fn releasable(&self, path: &Path) -> bool {
        let base = match self.settings.worktrees_dir.as_str() {
            "" => self.worktrees.clone(),
            dir => PathBuf::from(dir),
        };
        match (dunce::canonicalize(path), dunce::canonicalize(base)) {
            (Ok(path), Ok(base)) => path.starts_with(base) && git::is_clean(&path),
            _ => false,
        }
    }

    fn on_workspace(&self, method: &str, target: Target) -> Result<Value> {
        let workspace = find(self.db, &target.workspace_id)?;
        // Checkpoints/diffs de uma conversa em worktree pertencem à worktree, nunca ao workspace principal.
        let scoped_thread = matches!(
            method,
            "workspace.checkpoint"
                | "workspace.checkpoints"
                | "workspace.diff"
                | "workspace.rollback"
        )
        .then(|| target.thread_id.as_deref())
        .flatten();
        let scoped_worktree = if let Some(thread) = scoped_thread {
            validate_thread_workspace(self.db, &workspace.id, thread)?;
            subagent_worktree(self.db, &workspace, &self.worktrees, thread)?
        } else {
            None
        };
        let reads_shared_refs = match method {
            "workspace.checkpoints" => true,
            "workspace.diff" => target.turn.is_some(),
            _ => false,
        };
        let fallback = PathBuf::from(&workspace.path);
        let scoped_path = match &scoped_worktree {
            Some(scoped) if scoped.present => scoped.path.clone(),
            Some(scoped) if reads_shared_refs => fallback.clone(),
            Some(scoped) => bail!(trf!(
                "worktree do subagente ausente: {}",
                "subagent worktree missing: {}",
                scoped.path.display()
            )),
            None => fallback,
        };
        let path = scoped_path.as_path();
        // Sem thread ACP, os checkpoints manuais são do próprio workspace.
        let thread = target
            .thread_id
            .unwrap_or_else(|| format!("manual_{}", workspace.id));
        Ok(match method {
            "workspace.remove" => {
                self.remove(&workspace, target.force)?;
                json!({})
            }
            "workspace.checkpoint" => {
                let age = u64::from(self.settings.checkpoint_retention_days) * 24 * 60 * 60;
                serde_json::to_value(git::checkpoint(
                    path,
                    &self.tmp,
                    &thread,
                    self.settings.checkpoint_max_per_thread as usize,
                    Duration::from_secs(age),
                )?)?
            }
            "workspace.checkpoints" => serde_json::to_value(git::checkpoints(path, &thread)?)?,
            "workspace.status" => serde_json::to_value(git::status(path)?)?,
            "workspace.files" => serde_json::to_value(git::list_files(path)?)?,
            "workspace.file_read" => {
                let rel = target
                    .path
                    .as_deref()
                    .context(tr!("faltou path", "missing path"))?;
                serde_json::to_value(files::read_file_safe(path, rel)?)?
            }
            "workspace.file_write" => {
                let rel = target
                    .path
                    .as_deref()
                    .context(tr!("faltou path", "missing path"))?;
                let content = target
                    .content
                    .as_deref()
                    .context(tr!("faltou content", "missing content"))?;
                serde_json::to_value(files::write_file_safe(
                    path,
                    rel,
                    content,
                    target.expected_version.as_deref(),
                    target.create_new,
                )?)?
            }
            "workspace.diff" => serde_json::to_value(match target.turn {
                Some(turn) => git::diff_turn(path, &thread, turn)?,
                None => git::diff_working(path, &self.tmp, target.path.as_deref())?,
            })?,
            "workspace.rollback" => {
                let turn = target.turn.context(tr!("faltou turn", "missing turn"))?;
                serde_json::to_value(git::rollback(path, &self.tmp, &thread, turn)?)?
            }
            _ => bail!(trf!(
                "método desconhecido: {method}",
                "unknown method: {method}"
            )),
        })
    }

    fn projects(&self) -> Result<Vec<Project>> {
        let mut query = self
            .db
            .prepare("SELECT id, name, root_path FROM projects ORDER BY created_at, id")?;
        let rows = query.query_map([], |row| {
            Ok(Project {
                id: row.get(0)?,
                name: row.get(1)?,
                root_path: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn workspaces(&self) -> Result<Vec<Workspace>> {
        let mut query = self.db.prepare(&format!(
            "{WORKSPACE} WHERE is_archived = 0 ORDER BY created_at, id"
        ))?;
        let rows = query.query_map([], workspace_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Registra o diretório e o workspace que aponta para ele. Repetir é inócuo.
    fn add_project(&self, path: &Path) -> Result<Project> {
        ensure!(
            path.is_absolute() && path.is_dir(),
            tr!("diretório inválido", "invalid directory")
        );
        let root = dunce::canonicalize(git::toplevel(path).unwrap_or_else(|| path.to_owned()))?;
        let root_path = utf8(&root)?.to_owned();
        if let Some(existing) = self
            .projects()?
            .into_iter()
            .find(|p| p.root_path == root_path)
        {
            return Ok(existing);
        }
        let project = Project {
            id: new_id("proj")?,
            name: root
                .file_name()
                .map_or_else(|| "raiz".into(), |n| n.to_string_lossy().into_owned()),
            root_path,
        };
        let branch = git::current_branch(&root);
        let workspace = Workspace {
            id: new_id("ws")?,
            project_id: project.id.clone(),
            name: branch.clone().unwrap_or_else(|| project.name.clone()),
            branch,
            path: project.root_path.clone(),
            is_worktree: false,
        };
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO projects VALUES (?1, ?2, ?3, ?4, ?4)",
            params![project.id, project.name, project.root_path, now()?],
        )?;
        insert(&tx, &workspace)?;
        tx.commit()?;
        Ok(project)
    }

    /// Só o registro: nenhum arquivo do projeto é apagado. Com `force`, as worktrees
    /// continuam no disco e apenas saem do registro.
    fn remove_project(&self, id: &str, force: bool) -> Result<()> {
        project_root(self.db, id)?;
        ensure!(
            force
                || !self
                    .workspaces()?
                    .iter()
                    .any(|w| w.project_id == id && w.is_worktree),
            tr!(
                "remova antes as worktrees do projeto",
                "remove the project's worktrees first"
            )
        );
        self.db
            .execute("DELETE FROM projects WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Workspace da pasta do próprio projeto.
    pub(crate) fn main(&self, project_id: &str) -> Result<Workspace> {
        self.workspaces()?
            .into_iter()
            .find(|w| w.project_id == project_id && !w.is_worktree)
            .context(tr!(
                "projeto sem workspace principal",
                "project without a main workspace"
            ))
    }

    fn create(&self, request: Create) -> Result<Workspace> {
        let root = project_root(self.db, &request.project_id)?;
        if !request
            .use_worktree
            .unwrap_or(self.settings.default_use_worktree)
        {
            return self.main(&request.project_id);
        }
        ensure!(
            git::toplevel(&root).is_some(),
            tr!(
                "worktrees exigem um repositório Git",
                "worktrees require a Git repository"
            )
        );
        let slug = slug(&request.name)?;
        let base_dir = match self.settings.worktrees_dir.as_str() {
            "" => self.worktrees.clone(),
            custom => {
                ensure!(
                    Path::new(custom).is_absolute(),
                    tr!(
                        "worktrees_dir deve ser um caminho absoluto",
                        "worktrees_dir must be an absolute path"
                    )
                );
                PathBuf::from(custom)
            }
        };
        let path = base_dir.join(&request.project_id).join(&slug);
        ensure!(
            !path.exists(),
            trf!("já existe: {}", "already exists: {}", path.display())
        );
        let branch = request.branch.unwrap_or_else(|| format!("flux/{slug}"));
        let workspace = Workspace {
            id: new_id("ws")?,
            project_id: request.project_id,
            name: request.name,
            branch: Some(branch.clone()),
            path: utf8(&path)?.to_owned(),
            is_worktree: true,
        };
        if request.existing {
            git::add_worktree_at(&root, &path, &branch)?;
        } else {
            git::add_worktree(&root, &path, &branch, request.base_branch.as_deref())?;
        }
        if let Err(error) = insert(self.db, &workspace) {
            let _ = git::remove_worktree(&root, &path, true);
            return Err(error);
        }
        copy_local_files(&root, &path);
        Ok(workspace)
    }

    /// Onde uma conversa trabalha ao escolher `branch` com Worktree ligado: a
    /// worktree do Flux que já a tem, uma nova com ela, ou, se a pasta do
    /// projeto (ou outra do usuário) a segura, uma branch nova a partir dela.
    /// Diz se criou a worktree.
    pub(crate) fn for_branch(&self, project_id: &str, branch: &str) -> Result<(Workspace, bool)> {
        let root = project_root(self.db, project_id)?;
        let branch = &git::local_name(&root, branch)?;
        let found = self.workspaces()?.into_iter().find(|w| {
            w.project_id == project_id
                && w.is_worktree
                && git::current_branch(Path::new(&w.path)).as_deref() == Some(branch)
        });
        if let Some(workspace) = found {
            return Ok((workspace, false));
        }
        let held = git::current_branch(&root).as_deref() == Some(branch)
            || git::local_branches(&root)?
                .iter()
                .any(|(name, path)| name == branch && path.is_some());
        let id = new_id("wt")?;
        // O fim do id basta para não repetir pasta nem branch.
        let suffix = &id[id.len().saturating_sub(6)..];
        let name = format!("{}-{suffix}", branch.replace('/', "-"));
        let workspace = self.create(Create {
            project_id: project_id.to_owned(),
            name,
            use_worktree: Some(true),
            branch: (!held).then(|| branch.to_owned()),
            base_branch: held.then(|| branch.to_owned()),
            existing: !held,
        })?;
        Ok((workspace, true))
    }

    /// Apaga a worktree que ficou sem conversa. Só as criadas pelo Flux, sem
    /// alterações, numa branch e com os arquivos locais iguais aos originais,
    /// para nada se perder. Diz se apagou.
    pub(crate) fn discard_if_unused(&self, id: &str) -> Result<bool> {
        let workspace = find(self.db, id)?;
        let threads: i64 = self.db.query_row(
            "SELECT COUNT(*) FROM agent_threads WHERE workspace_id = ?1",
            [id],
            |row| row.get(0),
        )?;
        let base = match self.settings.worktrees_dir.as_str() {
            "" => self.worktrees.clone(),
            dir => PathBuf::from(dir),
        };
        let path = Path::new(&workspace.path);
        let managed = matches!(
            (dunce::canonicalize(path), dunce::canonicalize(base)),
            (Ok(path), Ok(base)) if path.starts_with(&base)
        );
        if !workspace.is_worktree
            || threads > 0
            || !managed
            || git::current_branch(path).is_none()
            || !git::is_clean(path)
            || local_files_changed(&project_root(self.db, &workspace.project_id)?, path)?
        {
            return Ok(false);
        }
        self.remove(&workspace, false)?;
        Ok(true)
    }

    fn remove(&self, workspace: &Workspace, force: bool) -> Result<()> {
        ensure!(
            workspace.is_worktree,
            tr!(
                "o workspace principal sai junto com o projeto",
                "the main workspace is removed along with the project"
            )
        );
        let root = project_root(self.db, &workspace.project_id)?;
        // Valida as cascatas (inclusive a reserva de repasse) antes de tocar no disco.
        // A transação impede nova reserva durante o Git e desfaz a exclusão se ele falhar.
        let tx = self.db.unchecked_transaction()?;
        tx.execute("DELETE FROM workspaces WHERE id = ?1", [&workspace.id])?;
        git::remove_worktree(&root, Path::new(&workspace.path), force)?;
        tx.commit()?;
        Ok(())
    }
}
