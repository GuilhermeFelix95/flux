//! Servidor MCP do controle da tela (`flux computer --thread <id>`). Quem age é o daemon.

use std::io::{self, BufRead, Write};

use anyhow::{Context, Result};
use flux_client::Client;
use serde_json::{Value, json};

/// Nome da ferramenta, ação no daemon, descrição, parâmetros e quais são obrigatórios.
fn tools() -> Vec<Value> {
    let number = |about: &str| json!({"type": "number", "description": about});
    let point =
        json!({"x": number("Coluna na última captura."), "y": number("Linha na última captura.")});
    let tool = |name: &str, about: &str, properties: Value, required: &[&str]| {
        json!({
            "name": format!("computer_{name}"),
            "description": about,
            "inputSchema": {"type": "object", "properties": properties, "required": required},
        })
    };
    vec![
        tool(
            "screenshot",
            "Captura a tela. Use só quando computer_elements não mostrar o que você precisa.",
            json!({}),
            &[],
        ),
        tool(
            "open",
            "Abre um app pelo nome ou o traz para a frente se já estiver aberto, dizendo qual foi o caso (você fecha no fim só o que abriu). Para trocar de app use isto, nunca Alt+Tab, barra de tarefas ou ícone na tela.",
            json!({"app": {"type": "string"}}),
            &["app"],
        ),
        tool(
            "close",
            "Fecha a janela em foco, apenas se você a abriu com computer_open nesta tarefa. É como você arruma o que abriu; não use atalhos para isso.",
            json!({}),
            &[],
        ),
        tool(
            "elements",
            "Lista botões, campos (com o conteúdo) e textos da janela ativa. SEMPRE a primeira opção, inclusive para conferir resultados e depois de abrir ou trocar de janela.",
            json!({}),
            &[],
        ),
        tool(
            "press",
            "Aciona um elemento listado por computer_elements, sem usar o mouse.",
            json!({"element": {"type": "integer", "minimum": 0}}),
            &["element"],
        ),
        tool(
            "set_text",
            "Preenche um campo de texto listado, substituindo o conteúdo.",
            json!({"element": {"type": "integer", "minimum": 0}, "text": {"type": "string"}}),
            &["element", "text"],
        ),
        tool("move", "Move o mouse.", point.clone(), &["x", "y"]),
        tool(
            "click",
            "Clica num ponto da última captura. count 2 é clique duplo.",
            json!({
                "x": point["x"], "y": point["y"],
                "button": {"type": "string", "enum": ["left", "right", "middle"]},
                "count": {"type": "integer", "minimum": 1, "maximum": 3},
            }),
            &["x", "y"],
        ),
        tool(
            "drag",
            "Arrasta com o botão esquerdo de (x, y) até (to_x, to_y).",
            json!({"x": point["x"], "y": point["y"], "to_x": number("Destino."), "to_y": number("Destino.")}),
            &["x", "y", "to_x", "to_y"],
        ),
        tool(
            "scroll",
            "Rola a roda do mouse sobre o ponto. dy positivo desce; dx positivo vai à direita.",
            json!({"x": point["x"], "y": point["y"], "dx": number("Cliques da roda."), "dy": number("Cliques da roda.")}),
            &["x", "y"],
        ),
        tool(
            "type",
            "Digita texto no campo que está com o foco. Prefira isto a clicar letra por letra.",
            json!({"text": {"type": "string"}}),
            &["text"],
        ),
        tool(
            "key",
            "Aperta uma tecla ou atalho, como \"enter\", \"ctrl+s\" ou \"alt+tab\".",
            json!({"keys": {"type": "string"}}),
            &["keys"],
        ),
        tool(
            "wait",
            "Espera o app reagir (até 10000 ms).",
            json!({"ms": {"type": "integer", "minimum": 0, "maximum": 10000}}),
            &["ms"],
        ),
    ]
}

/// Argumentos MCP mais o nome da ação; o `thread_id` vem do processo, nunca do modelo.
fn daemon_params(thread: &str, tool: &str, args: &Value) -> Option<Value> {
    let action = tool.strip_prefix("computer_")?;
    let mut params = args.as_object().cloned().unwrap_or_default();
    params.insert("thread_id".into(), thread.into());
    params.insert("action".into(), action.into());
    Some(params.into())
}

fn call(thread: &str, params: &Value) -> Value {
    let name = params["name"].as_str().unwrap_or_default();
    let reply = daemon_params(thread, name, &params["arguments"])
        .context("ferramenta desconhecida")
        .and_then(|params| {
            let mut client =
                Client::running()?.context("o Flux não está em execução; abra o app")?;
            client.call("computer.action", params)
        });
    reply.unwrap_or_else(|error| {
        json!({"content": [{"type": "text", "text": format!("{error:#}")}], "isError": true})
    })
}

fn handle(thread: &str, request: &Value) -> Option<Value> {
    let id = request.get("id")?.clone();
    let result = match request["method"].as_str().unwrap_or_default() {
        "initialize" => json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "flux-computer", "version": env!("CARGO_PKG_VERSION")},
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => call(thread, &request["params"]),
        other => {
            return Some(json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": format!("método desconhecido: {other}")}}));
        }
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub fn serve(thread: &str) -> Result<()> {
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let Ok(request) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        if let Some(reply) = handle(thread, &request) {
            serde_json::to_writer(&mut out, &reply)?;
            out.write_all(b"\n")?;
            out.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_an_action_the_daemon_understands() {
        let list = handle("t", &json!({"id": 1, "method": "tools/list"})).unwrap();
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 13);
        assert!(names.iter().all(|name| name.starts_with("computer_")));
        let spoofed = json!({"thread_id": "outra", "x": 1, "y": 2});
        let params = daemon_params("minha", "computer_click", &spoofed).unwrap();
        assert_eq!(params["thread_id"], "minha");
        assert_eq!(params["action"], "click");
        assert!(daemon_params("t", "rm_rf", &json!({})).is_none());
    }
}
