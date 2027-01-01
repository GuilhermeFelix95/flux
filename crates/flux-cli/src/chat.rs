//! Conversas pelo terminal: é por aqui que um agente fala com outro.

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{tr, trf};
use serde_json::{Value, json};

/// O daemon põe na conversa do agente; vazio quando é a pessoa no terminal.
pub(crate) const THREAD_ENV: &str = "FLUX_THREAD";

type Call<'a> = dyn FnMut(&str, Value) -> Result<Value> + 'a;

fn threads(call: &mut Call) -> Result<Vec<Value>> {
    match call("acp.thread_list", json!({}))? {
        Value::Array(list) => Ok(list),
        other => bail!("acp.thread_list: {other}"),
    }
}

fn text(thread: &Value, key: &str) -> String {
    // Título é livre: não pode controlar o terminal nem quebrar a tabela.
    thread[key]
        .as_str()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

/// Uma linha por conversa; `*` marca a de quem pergunta.
pub(crate) fn list(call: &mut Call, own: Option<&str>) -> Result<(Value, String)> {
    let threads = threads(call)?;
    let workspaces = call("workspace.list", json!({}))?;
    let lines: Vec<String> = threads
        .iter()
        .map(|thread| {
            let folder = workspaces
                .as_array()
                .into_iter()
                .flatten()
                .find(|w| w["id"] == thread["workspace_id"])
                .map(|w| text(w, "path"))
                .unwrap_or_default();
            let mine = if thread["id"].as_str() == own {
                "*"
            } else {
                " "
            };
            format!(
                "{mine} {}\t{}\t{}\t{}\t{folder}",
                text(thread, "id"),
                text(thread, "state"),
                text(thread, "provider_id"),
                text(thread, "title"),
            )
        })
        .collect();
    let shown = if lines.is_empty() {
        tr!("nenhuma conversa aberta", "no open conversation").into()
    } else {
        lines.join("\n")
    };
    Ok((Value::Array(threads), shown))
}

/// Envia à conversa `to` (id ou começo dele). Ocupada, a mensagem entra na fila.
pub(crate) fn send(
    call: &mut Call,
    own: Option<&str>,
    to: &str,
    message: &str,
) -> Result<(Value, String)> {
    ensure!(
        !message.trim().is_empty(),
        tr!("a mensagem está vazia", "the message is empty")
    );
    let threads = threads(call)?;
    let found: Vec<&Value> = threads
        .iter()
        .filter(|t| t["id"].as_str().is_some_and(|id| id.starts_with(to)))
        .collect();
    let target = found
        .iter()
        .find(|t| t["id"] == to)
        .copied()
        .or_else(|| (found.len() == 1 && !to.is_empty()).then(|| found[0]))
        .with_context(|| {
            trf!(
                "nenhuma conversa única com id {to}; veja `flux chat ls`",
                "no single conversation with id {to}; see `flux chat ls`"
            )
        })?;
    let id = text(target, "id");
    ensure!(
        own != Some(id.as_str()),
        tr!(
            "essa é a sua própria conversa",
            "that is your own conversation"
        )
    );
    // Quem recebe precisa saber que não é a pessoa falando, e para onde responder.
    let sender = own.and_then(|own| threads.iter().find(|t| t["id"] == own));
    let message = match sender {
        Some(sender) => {
            let (title, from) = (text(sender, "title"), text(sender, "id"));
            // A mensagem vem primeiro: numa conversa nova, é ela que vira o título.
            trf!(
                "{message}\n\n— Mensagem de outro agente, da conversa \"{title}\" ({from}). Para responder: flux chat send {from} \"…\"",
                "{message}\n\n— Message from another agent, in conversation \"{title}\" ({from}). To reply: flux chat send {from} \"…\""
            )
        }
        None => message.to_owned(),
    };
    call("acp.prompt", json!({"thread_id": id, "text": message}))?;
    let title = text(target, "title");
    Ok((
        json!({"thread_id": id}),
        trf!("enviada para \"{title}\"", "sent to \"{title}\""),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake<'a>(sent: &'a mut Vec<Value>) -> impl FnMut(&str, Value) -> Result<Value> + 'a {
        move |method, params| {
            Ok(match method {
                "acp.thread_list" => json!([
                    {"id": "thr_a1", "title": "API", "state": "idle",
                     "provider_id": "claude", "workspace_id": "ws"},
                    {"id": "thr_b2", "title": "Tela\u{1b}[2J", "state": "working",
                     "provider_id": "codex", "workspace_id": "ws"},
                ]),
                "workspace.list" => json!([{"id": "ws", "path": "/projeto"}]),
                _ => {
                    sent.push(params);
                    json!({})
                }
            })
        }
    }

    #[test]
    fn an_agent_lists_and_messages_another_conversation() {
        let mut sent = Vec::new();
        let mut call = fake(&mut sent);
        let (_, shown) = list(&mut call, Some("thr_a1")).unwrap();
        assert!(shown.starts_with("* thr_a1\tidle\tclaude\tAPI\t/projeto"));
        assert!(!shown.contains('\u{1b}'));
        send(&mut call, Some("thr_a1"), "thr_b", "os tipos mudaram").unwrap();
        for refused in ["thr_a1", "thr_", "nada", ""] {
            assert!(send(&mut call, Some("thr_a1"), refused, "oi").is_err());
        }
        assert!(send(&mut call, None, "thr_b2", "  ").is_err());
        drop(call);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["thread_id"], "thr_b2");
        let message = sent[0]["text"].as_str().unwrap();
        assert!(message.contains("flux chat send thr_a1"), "{message}");
        assert!(message.starts_with("os tipos mudaram"), "{message}");
    }
}
