//! O que as Configurações mostram e mudam no Flux experimental. Os segredos ficam no arquivo:
//! daqui só saem o tipo de conexão, o provedor, o e-mail e o modelo escolhido.

use std::{
    env,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::tr;
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, process::Command};

/// A mesma pasta que o `flux-agent` usa.
pub(crate) fn home(configured: Option<&String>) -> PathBuf {
    let var = |name: &str| env::var_os(name).filter(|v| !v.is_empty());
    configured
        .map(PathBuf::from)
        .or_else(|| var("FLUX_AGENT_HOME").map(PathBuf::from))
        .unwrap_or_else(|| {
            var("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(var("HOME").unwrap_or_default()).join(".config"))
                .join("flux/agent")
        })
}

/// Quando as contas ou a escolha do modelo mudaram. A pasta muda ao gravar ou apagar uma conta.
pub(crate) fn stamp(dir: &Path) -> u128 {
    ["auth", "auth.json", "model"]
        .iter()
        .filter_map(|name| {
            std::fs::metadata(dir.join(name))
                .and_then(|m| m.modified())
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|since| since.as_nanos())
        })
        .max()
        .unwrap_or(0)
}

/// Os arquivos de conta: um por conta, mais o `auth.json` de quando havia uma só.
fn account_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("auth"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    files.push(dir.join("auth.json"));
    files
}

fn account(path: &Path) -> Option<Value> {
    let auth: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let kind = auth["type"].as_str()?;
    let provider = auth["provider"].as_str().unwrap_or("openai");
    Some(json!({
        "id": if kind == "chatgpt" { "chatgpt" } else { provider },
        "email": auth["email"].as_str().unwrap_or_default(),
        "base_url": auth["base_url"].as_str().unwrap_or_default(),
    }))
}

pub(crate) fn status(dir: &Path) -> Value {
    let connections: Vec<Value> = account_files(dir)
        .iter()
        .filter_map(|p| account(p))
        .collect();
    let model = std::fs::read_to_string(dir.join("model")).unwrap_or_default();
    json!({"connections": connections, "model": model.trim()})
}

/// `None` volta a escolher em cada conversa.
pub(crate) fn set_model(dir: &Path, model: Option<&str>) -> Result<()> {
    let path = dir.join("model");
    let Some(model) = model.filter(|m| !m.is_empty()) else {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        };
    };
    ensure!(
        model.len() <= 100 && !model.contains(char::is_control),
        tr!("modelo inválido", "invalid model")
    );
    std::fs::create_dir_all(dir)?;
    std::fs::write(path, model)?;
    Ok(())
}

/// Sai só da conta pedida.
pub(crate) fn logout(dir: &Path, id: &str) -> Result<()> {
    for path in account_files(dir) {
        if account(&path).is_some_and(|a| a["id"] == id) {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Quem confere e grava a chave é o próprio `flux agent`, que a recebe pela entrada: ela não
/// aparece em argumentos, registros nem respostas.
pub(crate) async fn set_key(dir: &Path, provider: &str, key: &str, base_url: &str) -> Result<()> {
    ensure!(!key.trim().is_empty(), tr!("cole a chave", "paste the key"));
    ensure!(
        !key.trim().contains(char::is_whitespace),
        tr!("a chave tem espaços no meio", "the key has spaces in it")
    );
    let mut command = Command::new(super::resolve_flux_binary());
    command
        .args(["agent", "login", "key", provider])
        .args((!base_url.is_empty()).then_some(base_url))
        .env("FLUX_AGENT_HOME", dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().context("flux agent")?;
    let mut input = child.stdin.take().context("stdin")?;
    input
        .write_all(format!("{}\n", key.trim()).as_bytes())
        .await?;
    drop(input);
    let done = tokio::time::timeout(std::time::Duration::from_secs(30), child.wait_with_output())
        .await
        .context(tr!(
            "o provedor demorou demais para responder",
            "the provider took too long to answer"
        ))??;
    if !done.status.success() {
        let error = String::from_utf8_lossy(&done.stderr);
        bail!("{}", error.trim().trim_start_matches("Error: "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lists_every_account_but_never_the_secrets() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(status(dir.path())["connections"], json!([]));
        std::fs::create_dir(dir.path().join("auth")).unwrap();
        for (file, body) in [
            (
                "chatgpt",
                r#"{"type":"chatgpt","email":"a@b.c","access_token":"tk-segredo"}"#,
            ),
            (
                "openkodo",
                r#"{"type":"api_key","key":"sk-segredo","provider":"openkodo"}"#,
            ),
        ] {
            std::fs::write(dir.path().join(format!("auth/{file}.json")), body).unwrap();
        }
        set_model(dir.path(), Some("openkodo:glm-5.3")).unwrap();
        let shown = status(dir.path());
        assert_eq!(shown["connections"].as_array().unwrap().len(), 2);
        assert_eq!(shown["model"], "openkodo:glm-5.3");
        assert!(!shown.to_string().contains("segredo"));
        set_model(dir.path(), None).unwrap();
        logout(dir.path(), "openkodo").unwrap();
        assert_eq!(status(dir.path())["connections"][0]["id"], "chatgpt");
        assert_eq!(
            status(dir.path())["connections"].as_array().unwrap().len(),
            1
        );
    }
}
