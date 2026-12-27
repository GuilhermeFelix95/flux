//! Servidor MCP JSON-RPC 2.0 nativo via stdio (`flux mcp --thread <id>`).

use std::io::{self, BufRead, Write};

use anyhow::{Result, ensure};
use flux_client::Client;
use flux_protocol::QuestionSpec;
use serde_json::{Value, json};

const PROTOCOL_VERSION: &str = "2024-11-05";

fn write_msg(out: &mut impl Write, msg: &Value) -> Result<()> {
    serde_json::to_writer(&mut *out, msg)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

fn validate_questions(raw: &Value) -> Result<Vec<QuestionSpec>> {
    let items = raw
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("`questions` deve ser um array"))?;
    ensure!(
        (1..=4).contains(&items.len()),
        "`questions` deve conter entre 1 e 4 perguntas"
    );
    let mut parsed = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let q: QuestionSpec = serde_json::from_value(item.clone())
            .map_err(|e| anyhow::anyhow!("pergunta {} inválida: {e}", idx + 1))?;
        ensure!(
            !q.question.trim().is_empty(),
            "pergunta {} está vazia",
            idx + 1
        );
        ensure!(
            (2..=6).contains(&q.options.len()),
            "pergunta {} deve ter entre 2 e 6 opções",
            idx + 1
        );
        for (oi, opt) in q.options.iter().enumerate() {
            ensure!(
                !opt.trim().is_empty(),
                "opção {} da pergunta {} está vazia",
                oi + 1,
                idx + 1
            );
        }
        parsed.push(q);
    }
    Ok(parsed)
}

fn ask_question_tool_schema() -> Value {
    json!({
        "name": "flux_ask_question",
        "description": "Apresenta perguntas estruturadas ao usuário com seletor interativo no chat do Flux e aguarda as respostas.",
        "inputSchema": {
            "type": "object",
            "required": ["questions"],
            "properties": {
                "questions": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 4,
                    "items": {
                        "type": "object",
                        "required": ["question", "options"],
                        "properties": {
                            "question": {
                                "type": "string",
                                "minLength": 1,
                                "description": "Texto objetivo da pergunta."
                            },
                            "options": {
                                "type": "array",
                                "minItems": 2,
                                "maxItems": 6,
                                "items": { "type": "string", "minLength": 1 },
                                "description": "Opções de resposta. A UI sempre adiciona 'Outro' com texto livre."
                            },
                            "multi_select": {
                                "type": "boolean",
                                "default": false,
                                "description": "Permite selecionar mais de uma opção."
                            }
                        }
                    }
                }
            }
        }
    })
}

fn orchestrator_capabilities_tool_schema() -> Value {
    json!({
        "name": "flux_orchestrator_capabilities",
        "description": "Lista os provedores ACP disponíveis, modelos reais do catálogo e opções de effort/thought_level suportadas.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "search": {
                    "type": "string",
                    "description": "Filtro opcional case-insensitive por provedor ou nome/id do modelo."
                }
            }
        }
    })
}

fn delegate_task_tool_schema() -> Value {
    json!({
        "name": "flux_delegate_task",
        "description": "Delega uma tarefa para um subagente filho em sessão ACP isolada (sem histórico do pai), podendo escolher provedor, modelo, effort e isolamento em worktree Git temporária.",
        "inputSchema": {
            "type": "object",
            "required": ["task", "provider"],
            "properties": {
                "task": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Instrução completa e autocontida para o subagente."
                },
                "title": {
                    "type": "string",
                    "description": "Título curto exibido no card do subagente."
                },
                "role": {
                    "type": "string",
                    "description": "Papel do subagente (ex.: Executor, Revisor, Pesquisador)."
                },
                "provider": {
                    "type": "string",
                    "minLength": 1,
                    "description": "ID do provedor ACP disponível (ex.: antigravity, claude, codex)."
                },
                "model": {
                    "type": "string",
                    "description": "ID do modelo desejado (consulte flux_orchestrator_capabilities)."
                },
                "effort": {
                    "type": "string",
                    "description": "Nível de effort/thought_level desejado."
                },
                "isolation": {
                    "type": "string",
                    "enum": ["shared", "worktree"],
                    "default": "shared",
                    "description": "Usa o workspace compartilhado ou cria uma worktree Git temporária a partir do HEAD."
                },
                "mode": {
                    "type": "string",
                    "enum": ["wait", "async"],
                    "default": "wait",
                    "description": "Em 'wait' aguarda conclusão; em 'async' retorna imediatamente com task_id."
                },
                "resume_task_id": {
                    "type": "string",
                    "description": "Opcional: task_id de uma tarefa anterior já concluída/falha para continuar na mesma sessão ACP (ideal para o executor corrigir achados do revisor mantendo memória). Nunca use para o revisor."
                }
            }
        }
    })
}

fn task_status_tool_schema() -> Value {
    json!({
        "name": "flux_task_status",
        "description": "Consulta estado atual, última ação e resumo de um subagente delegado.",
        "inputSchema": {
            "type": "object",
            "required": ["task_id"],
            "properties": {
                "task_id": {
                    "type": "string",
                    "minLength": 1
                }
            }
        }
    })
}

fn task_cancel_tool_schema() -> Value {
    json!({
        "name": "flux_task_cancel",
        "description": "Cancela a execução de um subagente filho em andamento.",
        "inputSchema": {
            "type": "object",
            "required": ["task_id"],
            "properties": {
                "task_id": {
                    "type": "string",
                    "minLength": 1
                }
            }
        }
    })
}

fn tool_error(id: Value, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": message.into() }],
            "isError": true
        }
    })
}

fn call_daemon_tool(method: &str, params: Value) -> Result<Value, String> {
    match Client::connect().and_then(|mut c| c.call(method, params)) {
        Ok(resp) => {
            let text = serde_json::to_string(&resp)
                .map_err(|e| format!("falha ao serializar resposta: {e}"))?;
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "isError": false
            }))
        }
        Err(e) => Ok(json!({
            "content": [{ "type": "text", "text": format!("{e:#}") }],
            "isError": true
        })),
    }
}

fn handle_request(thread_id: &str, no_delegate: bool, req: &Value) -> Option<Value> {
    let method = req.get("method").and_then(Value::as_str).unwrap_or_default();
    if method == "notifications/initialized" || method.starts_with("notifications/") {
        return None;
    }
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "flux",
                "version": env!("CARGO_PKG_VERSION")
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let mut tools = vec![ask_question_tool_schema()];
            if !no_delegate {
                tools.push(orchestrator_capabilities_tool_schema());
                tools.push(delegate_task_tool_schema());
                tools.push(task_status_tool_schema());
                tools.push(task_cancel_tool_schema());
            }
            Ok(json!({ "tools": tools }))
        }
        "tools/call" => {
            let params = req.get("params").unwrap_or(&Value::Null);
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = params.get("arguments").unwrap_or(&Value::Null);
            match name {
                "flux_ask_question" => {
                    let questions = match validate_questions(&args["questions"]) {
                        Ok(q) => q,
                        Err(e) => return Some(tool_error(id, format!("{e:#}"))),
                    };
                    call_daemon_tool(
                        "acp.ask_question",
                        json!({
                            "thread_id": thread_id,
                            "questions": questions
                        }),
                    )
                }
                "flux_orchestrator_capabilities" => {
                    let mut p = json!({});
                    if let Some(search) = args.get("search").and_then(Value::as_str) {
                        p["search"] = json!(search);
                    }
                    call_daemon_tool("acp.orchestrator_capabilities", p)
                }
                "flux_delegate_task" => {
                    if no_delegate {
                        return Some(tool_error(
                            id,
                            "Delegação bloqueada: subagentes filhos executam a tarefa diretamente sem delegação recursiva.",
                        ));
                    }
                    let task = args
                        .get("task")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    if task.is_empty() {
                        return Some(tool_error(id, "`task` não pode ser vazio"));
                    }
                    let provider = args
                        .get("provider")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    if provider.is_empty() {
                        return Some(tool_error(id, "`provider` é obrigatório"));
                    }
                    let mut p = json!({
                        "parent_thread_id": thread_id,
                        "task": task,
                        "provider": provider,
                    });
                    for key in [
                        "title",
                        "role",
                        "model",
                        "effort",
                        "isolation",
                        "mode",
                        "resume_task_id",
                    ] {
                        if let Some(val) = args.get(key)
                            && !val.is_null()
                        {
                            p[key] = val.clone();
                        }
                    }
                    call_daemon_tool("acp.delegate_task", p)
                }
                "flux_task_status" => {
                    let task_id = args
                        .get("task_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    if task_id.is_empty() {
                        return Some(tool_error(id, "`task_id` é obrigatório"));
                    }
                    call_daemon_tool("acp.task_status", json!({ "task_id": task_id }))
                }
                "flux_task_cancel" => {
                    let task_id = args
                        .get("task_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    if task_id.is_empty() {
                        return Some(tool_error(id, "`task_id` é obrigatório"));
                    }
                    call_daemon_tool("acp.task_cancel", json!({ "task_id": task_id }))
                }
                _ => Err(format!("ferramenta desconhecida: {name}")),
            }
        }
        other => Err(format!("método não suportado: {other}")),
    };

    let response = match result {
        Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
        Err(msg) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": msg }
        }),
    };
    Some(response)
}

pub fn serve(thread_id: &str, no_delegate: bool) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("flux mcp: erro ao ler stdin: {e}");
                break;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("flux mcp: JSON inválido: {e}");
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("JSON inválido: {e}") }
                });
                let _ = write_msg(&mut out, &err);
                continue;
            }
        };
        if let Some(resp) = handle_request(thread_id, no_delegate, &req) {
            write_msg(&mut out, &resp)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_and_tools_list_follow_mcp_schema() {
        let init = handle_request(
            "thr_1",
            false,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }),
        )
        .expect("resposta initialize");
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(init["result"]["serverInfo"]["name"], "flux");

        let notif = handle_request(
            "thr_1",
            false,
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        );
        assert!(notif.is_none());

        let tools = handle_request(
            "thr_1",
            false,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        )
        .expect("resposta tools/list");
        let list = tools["result"]["tools"].as_array().unwrap();
        assert_eq!(list.len(), 5);
        assert_eq!(list[0]["name"], "flux_ask_question");
        assert_eq!(list[1]["name"], "flux_orchestrator_capabilities");
        assert_eq!(list[2]["name"], "flux_delegate_task");
        assert_eq!(list[3]["name"], "flux_task_status");
        assert_eq!(list[4]["name"], "flux_task_cancel");
        assert_eq!(
            list[0]["inputSchema"]["properties"]["questions"]["minItems"],
            1
        );
        assert_eq!(
            list[0]["inputSchema"]["properties"]["questions"]["maxItems"],
            4
        );
        assert_eq!(
            list[2]["inputSchema"]["properties"]["resume_task_id"]["type"],
            "string"
        );
    }

    #[test]
    fn no_delegate_exposes_only_ask_question_and_blocks_delegation() {
        let tools = handle_request(
            "thr_child",
            true,
            &json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/list" }),
        )
        .expect("resposta tools/list");
        let list = tools["result"]["tools"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["name"], "flux_ask_question");

        let blocked = handle_request(
            "thr_child",
            true,
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "flux_delegate_task",
                    "arguments": {
                        "task": "subtarefa proibida",
                        "provider": "claude"
                    }
                }
            }),
        )
        .expect("resposta tools/call");
        assert_eq!(blocked["result"]["isError"], true);
        let msg = blocked["result"]["content"][0]["text"].as_str().unwrap();
        assert!(msg.contains("recursiva"));
    }

    #[test]
    fn validate_questions_enforces_bounds() {
        let ok = json!([{
            "question": "Qual runtime?",
            "options": ["Python (Recomendado)", "Node"],
            "multi_select": false
        }]);
        assert_eq!(validate_questions(&ok).unwrap().len(), 1);

        assert!(validate_questions(&json!([])).is_err());
        assert!(validate_questions(&json!([{ "question": "q", "options": ["só uma"] }])).is_err());
        assert!(validate_questions(&json!([{ "question": "", "options": ["a", "b"] }])).is_err());
    }
}
