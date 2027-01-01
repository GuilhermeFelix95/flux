//! Aba GitHub: o que o daemon lê pelo `gh` e as ações que só a interface pode pedir.

use serde::{Deserialize, Serialize};

use crate::{GhProblem, GitCheckState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    #[default]
    Squash,
    Merge,
    Rebase,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRepo {
    /// `dono/nome`.
    pub slug: String,
    pub url: String,
    /// Conta conectada no `gh`.
    pub viewer: String,
    /// Formas de merge que o repositório permite; squash vem primeiro.
    pub merge_methods: Vec<MergeMethod>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubPrItem {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub branch: String,
    pub url: String,
    /// `OPEN`, `MERGED` ou `CLOSED`.
    pub state: String,
    pub draft: bool,
    /// Resumo dos checks; `None` sem CI.
    pub checks: Option<GitCheckState>,
    /// `APPROVED`, `CHANGES_REQUESTED`, `REVIEW_REQUIRED` ou vazio.
    pub review: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubIssueItem {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub url: String,
    pub comments: usize,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRunItem {
    pub id: u64,
    pub title: String,
    pub workflow: String,
    pub branch: String,
    pub event: String,
    pub state: GitCheckState,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubOverview {
    /// `None` quando o projeto não tem remoto no GitHub.
    pub repo: Option<GithubRepo>,
    /// `gh` ausente ou sem login.
    pub problem: Option<GhProblem>,
    pub open: Vec<GithubPrItem>,
    pub merged: Vec<GithubPrItem>,
    pub issues: Vec<GithubIssueItem>,
    pub runs: Vec<GithubRunItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubCheck {
    pub name: String,
    pub state: GitCheckState,
    pub seconds: Option<u64>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubCommit {
    pub oid: String,
    pub title: String,
    pub author: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubFile {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

/// Comentário da conversa, revisão ou comentário em linha do diff.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubComment {
    pub author: String,
    pub body: String,
    /// Estado da revisão: `APPROVED`, `CHANGES_REQUESTED` ou `COMMENTED`.
    pub review: Option<String>,
    pub path: Option<String>,
    pub line: Option<u64>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubPull {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub url: String,
    pub state: String,
    pub draft: bool,
    pub author: String,
    pub branch: String,
    pub base: String,
    /// Commit visto: merge e aprovação só valem para ele.
    pub head: String,
    pub additions: u64,
    pub deletions: u64,
    /// `MERGEABLE`, `CONFLICTING` ou `UNKNOWN`.
    pub mergeable: String,
    pub commits: Vec<GithubCommit>,
    pub files: Vec<GithubFile>,
    pub checks: Vec<GithubCheck>,
    /// Em ordem de envio.
    pub comments: Vec<GithubComment>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubIssue {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub url: String,
    pub state: String,
    pub author: String,
    pub comments: Vec<GithubComment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubStep {
    pub name: String,
    pub state: GitCheckState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubJob {
    pub id: u64,
    pub name: String,
    pub state: GitCheckState,
    pub seconds: Option<u64>,
    pub steps: Vec<GithubStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRun {
    pub item: GithubRunItem,
    pub jobs: Vec<GithubJob>,
}

/// Escrita no GitHub. O daemon só aceita do canal da interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GithubAction {
    Merge {
        number: u64,
        method: MergeMethod,
        head: String,
    },
    /// `APPROVE`, `REQUEST_CHANGES` ou `COMMENT`, presos ao commit visto.
    Review {
        number: u64,
        head: String,
        event: String,
        body: String,
    },
    Comment {
        number: u64,
        body: String,
    },
    Close {
        number: u64,
        issue: bool,
    },
    Reopen {
        number: u64,
        issue: bool,
    },
    Rerun {
        run: u64,
        failed_only: bool,
    },
}

/// PR do usuário, em qualquer repositório, para avisar com a aba fechada.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubWatchItem {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub state: String,
    pub ci_failed: bool,
    /// `(id, estado)` da última revisão de outra pessoa.
    pub review: Option<(String, String)>,
}

/// O que mudou num PR do usuário desde a consulta anterior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GithubEvent {
    CiFailed,
    Reviewed,
    ChangesRequested,
    Approved,
    Merged,
}

/// Compara duas consultas. PR que aparece pela primeira vez não gera aviso:
/// não há como saber o que é novo nele.
pub fn github_events<'a>(
    before: &[GithubWatchItem],
    now: &'a [GithubWatchItem],
) -> Vec<(&'a GithubWatchItem, GithubEvent)> {
    let mut events = Vec::new();
    for item in now {
        let Some(old) = before
            .iter()
            .find(|old| old.repo == item.repo && old.number == item.number)
        else {
            continue;
        };
        if item.state == "MERGED" {
            if old.state != "MERGED" {
                events.push((item, GithubEvent::Merged));
            }
            continue;
        }
        if item.state != "OPEN" {
            continue;
        }
        if item.ci_failed && !old.ci_failed {
            events.push((item, GithubEvent::CiFailed));
        }
        if let Some((id, state)) = &item.review
            && old.review.as_ref().is_none_or(|(old, _)| old != id)
        {
            events.push((
                item,
                match state.as_str() {
                    "APPROVED" => GithubEvent::Approved,
                    "CHANGES_REQUESTED" => GithubEvent::ChangesRequested,
                    _ => GithubEvent::Reviewed,
                },
            ));
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(state: &str, ci_failed: bool, review: Option<&str>) -> GithubWatchItem {
        GithubWatchItem {
            repo: "o/r".into(),
            number: 1,
            title: "t".into(),
            state: state.into(),
            ci_failed,
            review: review.map(|id| (id.into(), "CHANGES_REQUESTED".into())),
        }
    }

    #[test]
    fn reports_only_what_changed_since_the_last_check() {
        let before = [item("OPEN", false, None)];
        let now = [item("OPEN", true, Some("r1"))];
        let kinds: Vec<_> = github_events(&before, &now).iter().map(|e| e.1).collect();
        assert_eq!(
            kinds,
            [GithubEvent::CiFailed, GithubEvent::ChangesRequested]
        );
        assert!(github_events(&now, &now).is_empty());
        let merged = [item("MERGED", true, Some("r1"))];
        assert_eq!(github_events(&now, &merged)[0].1, GithubEvent::Merged);
        assert!(github_events(&[], &merged).is_empty());
    }
}
