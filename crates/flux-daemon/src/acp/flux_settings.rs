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

/// Quando a conexão ou a escolha do modelo mudou.
pub(crate) fn stamp(dir: &Path) -> u128 {
    ["auth.json", "model"]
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

pub(crate) fn status(dir: &Path) -> Value {
    let auth: Value = std::fs::read(dir.join("auth.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default();
    let model = std::fs::read_to_string(dir.join("model")).unwrap_or_default();
    json!({
        "auth": auth["type"].as_str().unwrap_or_default(),
        "email": auth["email"].as_str().unwrap_or_default(),
        "provider": auth["provider"].as_str().unwrap_or("openai"),
        "base_url": auth["base_url"].as_str().unwrap_or_default(),
        "model": model.trim(),
    })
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

pub(crate) fn logout(dir: &Path) -> Result<()> {
    match std::fs::remove_file(dir.join("auth.json")) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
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
    fn status_shows_the_connection_but_never_the_secret() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(status(dir.path())["auth"], "");
        std::fs::write(
            dir.path().join("auth.json"),
            r#"{"type":"api_key","key":"sk-segredo"}"#,
        )
        .unwrap();
        set_model(dir.path(), Some("gpt-6-luna")).unwrap();
        let shown = status(dir.path());
        assert_eq!(shown["auth"], "api_key");
        assert_eq!(shown["model"], "gpt-6-luna");
        assert!(!shown.to_string().contains("sk-segredo"));
        set_model(dir.path(), None).unwrap();
        logout(dir.path()).unwrap();
        assert_eq!(status(dir.path())["model"], "");
        assert_eq!(status(dir.path())["auth"], "");
    }
}
