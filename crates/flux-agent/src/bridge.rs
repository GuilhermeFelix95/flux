//! Ponte de MCP: fala `stdio` com o agente e HTTP com um servidor local, como o BrowserOS neo.
//! Assim vale para qualquer agente, inclusive os que só aceitam servidores por `stdio`.

use std::io::{BufRead, Write};

use anyhow::Context;
use serde_json::{Value, json};

/// As mensagens de um corpo de resposta: JSON direto ou eventos (`data:`) de SSE.
fn messages(body: &str) -> Vec<Value> {
    if let Ok(message) = serde_json::from_str::<Value>(body) {
        return vec![message];
    }
    body.lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .filter_map(|data| serde_json::from_str(data.trim()).ok())
        .collect()
}

pub fn run(url: &str) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let client = reqwest::Client::builder().no_proxy().build()?;
    let mut session: Option<String> = None;
    let mut out = std::io::stdout().lock();
    // ponytail: um pedido por vez; paralelizar se algum servidor precisar.
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = serde_json::from_str(&line).context("mensagem MCP inválida")?;
        let sent = runtime.block_on(async {
            let mut post = client
                .post(url)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .body(line.clone());
            if let Some(id) = &session {
                post = post.header("Mcp-Session-Id", id);
            }
            let response = post.send().await?.error_for_status()?;
            if let Some(id) = response.headers().get("mcp-session-id") {
                session = id.to_str().ok().map(str::to_owned);
            }
            response.text().await
        });
        let replies = match sent {
            Ok(body) => messages(&body),
            // Sem `id` é notificação: não há a quem responder.
            Err(error) if request.get("id").is_some() => vec![json!({
                "jsonrpc": "2.0",
                "id": request["id"],
                "error": {"code": -32000, "message": format!("{url}: {error}")},
            })],
            Err(_) => Vec::new(),
        };
        for reply in replies {
            writeln!(out, "{reply}")?;
        }
        out.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_plain_json_and_event_streams() {
        assert_eq!(messages(r#"{"id":1}"#), [json!({"id": 1})]);
        let stream = "data: \nid: 0\nretry: 3000\n\ndata: {\"id\":2}\n\n";
        assert_eq!(messages(stream), [json!({"id": 2})]);
        assert!(messages("").is_empty());
    }
}
