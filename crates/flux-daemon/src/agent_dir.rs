//! Onde o agente está trabalhando, quando não é a pasta do projeto: outra worktree
//! do mesmo repositório, percebida pelos arquivos que edita e comandos que roda.

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::Mutex,
};

use flux_protocol::AgentPlace;
use serde_json::Value;

use crate::git;

/// Quantas pastas recentes vale a pena examinar por conversa.
const RECENT: usize = 8;

#[derive(Default)]
pub(crate) struct AgentDirs(Mutex<HashMap<String, VecDeque<PathBuf>>>);

impl AgentDirs {
    /// Só anota os caminhos; o Git é consultado depois, fora do fluxo da conversa.
    pub(crate) fn note(&self, thread: &str, update: &Value) {
        let found = touched(update);
        if found.is_empty() {
            return;
        }
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let recent = map.entry(thread.to_owned()).or_default();
        for path in found {
            recent.retain(|p| p != &path);
            recent.push_front(path);
        }
        recent.truncate(RECENT);
    }

    /// A worktree mais recente do repositório de `root`; `None` se for o próprio `root`.
    pub(crate) fn place(&self, thread: &str, root: &Path) -> Option<AgentPlace> {
        let recent = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(thread)?
            .clone();
        let repo = git::common_dir(root)?;
        let here = git::toplevel(root)?;
        let top = recent.iter().find_map(|path| {
            let dir = path.ancestors().find(|p| p.is_dir())?;
            let top = git::toplevel(dir)?;
            (git::common_dir(&top)? == repo).then_some(top)
        })?;
        if top == here {
            return None;
        }
        Some(AgentPlace {
            thread_id: thread.to_owned(),
            branch: git::current_branch(&top)?,
            path: top.to_string_lossy().into_owned(),
        })
    }
}

/// Caminhos absolutos em que uma chamada de ferramenta mexe, do mais antigo ao mais novo.
/// Leituras não contam: olhar outra pasta não é trabalhar nela.
fn touched(update: &Value) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let input = &update["rawInput"];
    for key in ["cwd", "workdir"] {
        found.extend(input[key].as_str().map(PathBuf::from));
    }
    let command = match &input["command"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    };
    let words: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')'))
        .filter(|w| !w.is_empty())
        .collect();
    for (i, word) in words.iter().enumerate() {
        let target = match *word {
            "cd" => words.get(i + 1),
            "-C" if i > 0 && words[i - 1] == "git" => words.get(i + 1),
            _ => None,
        };
        found.extend(target.map(|t| expand_home(t.trim_matches(|c| matches!(c, '"' | '\'')))));
    }
    if matches!(update["kind"].as_str(), Some("edit" | "delete" | "move")) {
        for location in update["locations"].as_array().into_iter().flatten() {
            found.extend(location["path"].as_str().map(PathBuf::from));
        }
    }
    found.retain(|path| path.is_absolute());
    found
}

fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_protocol::os::Canonical as _;
    use serde_json::json;

    #[test]
    fn follows_the_agent_into_another_worktree_and_back() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonical().unwrap().join("repo");
        std::fs::create_dir(&root).unwrap();
        let sh = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap()
                .status;
            assert!(status.success(), "{args:?}");
        };
        sh(&["init", "-q", "-b", "main"]);
        sh(&["commit", "-q", "--allow-empty", "-m", "a"]);
        let other = root.parent().unwrap().join("outra");
        sh(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "fix/x",
            other.to_str().unwrap(),
        ]);

        let dirs = AgentDirs::default();
        assert_eq!(dirs.place("t", &root), None);
        let command = format!("cd {} && git status", other.display());
        dirs.note("t", &json!({"rawInput": {"command": command}}));
        let place = dirs.place("t", &root).expect("worktree");
        assert_eq!(place.branch, "fix/x");

        // Ler outra pasta ou escrever fora do repositório não muda nada.
        dirs.note(
            "t",
            &json!({"kind": "read", "locations": [{"path": root.join("a")}]}),
        );
        dirs.note(
            "t",
            &json!({"kind": "edit", "locations": [{"path": "/tmp/solto.txt"}]}),
        );
        assert_eq!(dirs.place("t", &root), Some(place));

        dirs.note(
            "t",
            &json!({"kind": "edit", "locations": [{"path": root.join("a.rs")}]}),
        );
        assert_eq!(dirs.place("t", &root), None);
    }
}
