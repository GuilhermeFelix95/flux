//! Orquestradores customizados carregados de `<config_dir>/orchestrators/*.toml`.
use flux_protocol::os::Canonical as _;

use flux_protocol::trf;
use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use flux_protocol::{OrchestratorPlanner, OrchestratorSpec};
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// Canal de broadcast para notificar clientes quando os orquestradores são recarregados.
pub struct OrchestratorEvents {
    tx: broadcast::Sender<Value>,
}

impl Default for OrchestratorEvents {
    fn default() -> Self {
        let (tx, _) = broadcast::channel(64);
        Self { tx }
    }
}

impl OrchestratorEvents {
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.tx.subscribe()
    }

    pub fn emit_reloaded(&self, orchestrators: &[OrchestratorSpec]) {
        let _ = self.tx.send(json!({
            "jsonrpc": "2.0",
            "method": "orchestrator.event",
            "params": {
                "kind": "reloaded",
                "orchestrators": orchestrators,
            }
        }));
    }
}

/// Resolve o diretório de orquestradores a partir do caminho do `config.toml`.
pub fn orchestrators_dir(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or(config_path)
        .join("orchestrators")
}

/// Valida o `id` de um orquestrador: 1..=64 chars, apenas `[a-z0-9_-]`.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Carrega todos os arquivos `*.toml` de `dir` ordenados por `name.to_lowercase()`.
/// Erros de parse ficam isolados em `OrchestratorSpec { error: Some(msg), .. }`.
pub fn load_all(dir: &Path) -> Vec<OrchestratorSpec> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut specs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("invalido")
            .to_owned();
        let spec = match load_file(&path, &stem) {
            Ok(s) => s,
            Err(err) => OrchestratorSpec {
                id: stem.clone(),
                name: stem,
                description: String::new(),
                planner: OrchestratorPlanner {
                    provider: String::new(),
                    model: None,
                    effort: None,
                },
                roles: Vec::new(),
                error: Some(format!("{err:#}")),
            },
        };
        specs.push(spec);
    }
    specs.sort_by_key(|s| s.name.to_lowercase());
    specs
}

fn load_file(path: &Path, stem: &str) -> Result<OrchestratorSpec> {
    let raw = fs::read_to_string(path).with_context(|| format!("ler {}", path.display()))?;
    let mut spec: OrchestratorSpec = toml::from_str(&raw).with_context(|| {
        trf!(
            "parse inválido em {}",
            "invalid parse in {}",
            path.display()
        )
    })?;
    ensure!(
        valid_id(&spec.id),
        trf!(
            "id inválido '{}': use apenas [a-z0-9_-] (1..=64)",
            "invalid id '{}': use only [a-z0-9_-] (1..=64)",
            spec.id
        )
    );
    ensure!(
        !spec.name.trim().is_empty(),
        trf!(
            "nome do orquestrador vazio em {stem}.toml",
            "empty orchestrator name in {stem}.toml"
        )
    );
    ensure!(
        !spec.planner.provider.trim().is_empty(),
        trf!(
            "planner.provider vazio em {stem}.toml",
            "empty planner.provider in {stem}.toml"
        )
    );
    spec.error = None;
    Ok(spec)
}

/// Remove `<dir>/<id>.toml` com validação estrita contra *path traversal*.
pub fn delete(dir: &Path, id: &str) -> Result<()> {
    ensure!(
        valid_id(id),
        trf!(
            "id de orquestrador inválido: {id}",
            "invalid orchestrator id: {id}"
        )
    );
    let root = dir.canonical().with_context(|| {
        trf!(
            "diretório inexistente: {}",
            "directory does not exist: {}",
            dir.display()
        )
    })?;
    let candidate = dir.join(format!("{id}.toml"));
    let target = candidate.canonical().with_context(|| {
        trf!(
            "orquestrador não encontrado: {id}",
            "orchestrator not found: {id}"
        )
    })?;
    ensure!(
        target.starts_with(&root) && target != root && target.is_file(),
        trf!(
            "caminho inválido para remoção: {id}",
            "invalid path for removal: {id}"
        )
    );
    fs::remove_file(&target).with_context(|| format!("remover {}", target.display()))?;
    Ok(())
}

fn role_matches_keywords(role: &flux_protocol::OrchestratorRole, keywords: &[&str]) -> bool {
    let hay = format!("{} {} {}", role.id, role.name, role.when).to_lowercase();
    keywords.iter().any(|kw| hay.contains(kw))
}

/// Gera o contrato de roteamento genérico e conciso anexado ao `wire_prompt` quando há perfil ativo.
pub fn build_routing_contract(spec: &OrchestratorSpec) -> String {
    let mut out = format!(
        "<flux_orchestrator_profile name=\"{}\" id=\"{}\">\n\
         Você está atuando como planejador/orquestrador deste perfil.\n",
        spec.name, spec.id
    );
    if !spec.description.trim().is_empty() {
        out.push_str(&format!("Descrição: {}\n", spec.description.trim()));
    }
    if spec.roles.is_empty() {
        out.push_str(
            "Nenhum papel adicional configurado neste perfil; responda e planeje diretamente.\n",
        );
    } else {
        out.push_str("Papéis definidos pelo usuário para delegação via `flux_delegate_task`:\n");
        for role in &spec.roles {
            let model = role.model.as_deref().unwrap_or("default");
            let effort = role.effort.as_deref().unwrap_or("default");
            let isolation = if role.isolation == "worktree" {
                "worktree"
            } else {
                "shared"
            };
            let when = if role.when.trim().is_empty() {
                "conforme necessário"
            } else {
                role.when.trim()
            };
            out.push_str(&format!(
                "- {} (id: `{}`): provider=`{}`, model=`{}`, effort=`{}`, isolation=`{}` — {}\n",
                role.name, role.id, role.provider, model, effort, isolation, when
            ));
        }
        let has_executor = spec.roles.iter().any(|r| {
            role_matches_keywords(
                r,
                &[
                    "execut",
                    "implement",
                    "cod",
                    "dev",
                    "build",
                    "edit",
                    "escrita",
                    "arquivo",
                    "author",
                    "worker",
                ],
            )
        });
        let has_reviewer = spec.roles.iter().any(|r| {
            role_matches_keywords(r, &["revis", "review", "audit", "qa", "verific", "checker"])
        });
        if has_executor || has_reviewer {
            out.push_str(
                "Regras obrigatórias deste perfil, mesmo que o pedido não mencione orquestração:\n",
            );
            let mut n = 1usize;
            if has_executor {
                out.push_str(&format!(
                    "{n}. Se o pedido criar, alterar ou apagar arquivos, NÃO escreva nem altere arquivos você mesmo: \
                     chame `flux_delegate_task` para o papel adequado ao escopo configurado pelo usuário, por menor que seja a tarefa.\n"
                ));
                n += 1;
                out.push_str(&format!(
                    "{n}. Se houver correções para uma tarefa já delegada ao executor, retome-a chamando `flux_delegate_task` com `resume_task_id` da tarefa anterior.\n"
                ));
                n += 1;
            }
            if has_reviewer {
                out.push_str(&format!(
                    "{n}. Depois da execução, chame `flux_delegate_task` para cada papel de revisão configurado (sempre em sessão nova, sem `resume_task_id`, para revisar sem viés).\n"
                ));
            } else {
                out.push_str(&format!(
                    "{n}. Caso um papel de revisão seja adicionado no perfil, acione-o sempre em sessão nova (sem `resume_task_id`, para revisar sem viés).\n"
                ));
            }
            n += 1;
            out.push_str(&format!(
                "{n}. Você pode ler o projeto para planejar. Perguntas que não correspondem aos papéis acima, responda direto.\n"
            ));
            n += 1;
            out.push_str(&format!(
                "{n}. Se a delegação falhar, informe o usuário em vez de executar no lugar do papel.\n"
            ));
        } else {
            out.push_str(
                "Regras deste perfil:\n\
                 1. Delegue via `flux_delegate_task` apenas quando o pedido corresponder ao `when` de um dos papéis listados.\n\
                 2. Quando nenhum papel se aplicar, responda direto sem forçar delegação.\n\
                 3. Se a delegação falhar, informe o usuário em vez de fingir a execução do papel.\n",
            );
        }
    }
    out.push_str(
        "Ao delegar uma tarefa para um papel acima, use exatamente o `provider`, `model`, `effort` e `isolation` definidos.\n\
         </flux_orchestrator_profile>",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_multiple_orchestrators_and_isolates_parse_errors() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("alpha.toml"),
            r#"
id = "alpha"
name = "Zeta Team"
description = "Segundo na ordenação"

[planner]
provider = "antigravity"
model = "gemini-4-neon"
effort = "medium"

[[roles]]
id = "executor"
name = "Executor"
provider = "antigravity"
model = "gemini-helium"
effort = "high"
isolation = "shared"
when = "Implementar código"
"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("beta.toml"),
            r#"
id = "beta"
name = "Alpha Team"

[planner]
provider = "claude"
"#,
        )
        .unwrap();
        fs::write(dir.path().join("broken.toml"), "id = [invalido").unwrap();

        let list = load_all(dir.path());
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].name, "Alpha Team");
        assert!(list[0].error.is_none());
        assert_eq!(list[1].id, "broken");
        assert!(list[1].error.is_some());
        assert_eq!(list[2].name, "Zeta Team");
        assert!(list[2].error.is_none());

        let contract = build_routing_contract(&list[2]);
        assert!(contract.contains("<flux_orchestrator_profile name=\"Zeta Team\""));
        assert!(contract.contains("provider=`antigravity`"));
        assert!(contract.contains("model=`gemini-helium`"));
        assert!(contract.contains("effort=`high`"));
    }

    #[test]
    fn contract_forces_delegation_instead_of_only_describing_it() {
        let spec: OrchestratorSpec = toml::from_str(
            r#"
id = "g"
name = "G"
[planner]
provider = "antigravity"
[[roles]]
id = "executor"
name = "Executor de código"
provider = "antigravity"
"#,
        )
        .unwrap();
        let contract = build_routing_contract(&spec);
        eprintln!("{contract}");
        assert!(contract.contains("NÃO escreva nem altere arquivos você mesmo"));
        assert!(contract.contains("chame `flux_delegate_task`"));
        assert!(contract.contains("resume_task_id"));
        assert!(contract.contains("sem viés"));
        assert!(contract.contains("responda direto"));
    }

    #[test]
    fn contract_does_not_force_delegation_for_empty_or_non_executor_roles() {
        let empty: OrchestratorSpec = toml::from_str(
            r#"
id = "solo"
name = "Solo"
[planner]
provider = "claude"
"#,
        )
        .unwrap();
        let solo_contract = build_routing_contract(&empty);
        assert!(!solo_contract.contains("NÃO escreva nem altere arquivos"));
        assert!(!solo_contract.contains("revisão"));
        assert!(solo_contract.contains("Nenhum papel adicional configurado"));

        let researcher_only: OrchestratorSpec = toml::from_str(
            r#"
id = "pesquisa"
name = "Pesquisa"
[planner]
provider = "claude"
[[roles]]
id = "pesquisador"
name = "Pesquisador"
provider = "antigravity"
when = "Pesquisar referências externas"
"#,
        )
        .unwrap();
        let research_contract = build_routing_contract(&researcher_only);
        assert!(!research_contract.contains("NÃO escreva nem altere arquivos"));
        assert!(!research_contract.contains("sem viés"));
        assert!(research_contract.contains("sem forçar delegação"));
    }

    #[test]
    fn delete_rejects_traversal_and_removes_valid_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("time-dev.toml");
        fs::write(
            &file,
            r#"
id = "time-dev"
name = "Time Dev"
[planner]
provider = "codex"
"#,
        )
        .unwrap();

        assert!(delete(dir.path(), "../secret").is_err());
        assert!(delete(dir.path(), "a/b").is_err());
        assert!(delete(dir.path(), "Time-Dev").is_err());
        assert!(file.exists());

        delete(dir.path(), "time-dev").unwrap();
        assert!(!file.exists());
    }
}
