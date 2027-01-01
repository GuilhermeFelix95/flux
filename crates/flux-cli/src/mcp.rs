//! Servidor MCP JSON-RPC 2.0 nativo via stdio (`flux mcp --thread <id>`).

use std::{
    io::{self, BufRead, Write},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, ensure};
use flux_client::Client;
use flux_protocol::{
    CredentialFieldSpec, MAX_CREDENTIAL_FIELDS, QuestionSpec, validate_credential_request_spec,
};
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

/// O guia vai na descrição: é o que faz modelos diferentes desenharem do mesmo jeito.
fn show_visual_tool_schema() -> Value {
    json!({
        "name": "flux_show_visual",
        "description": "Desenha um SVG dentro da sua resposta no chat do Flux (diagrama, fluxo, gráfico, mockup de tela). Use quando um desenho explicar melhor que texto, ou quando o usuário pedir um diagrama ou mockup. O usuário pode copiar como imagem e baixar. Depois de chamar, continue a resposta sem repetir o desenho em texto.\nRegras: um único <svg xmlns=\"http://www.w3.org/2000/svg\"> com width=\"680\" e height ajustada ao conteúdo, sem scripts, sem imagens externas nem foreignObject. Comece com um retângulo de fundo #0e0e10 com cantos de 12. Superfícies #1a1a1e, bordas #2e2e34, texto #f2f2f3, texto secundário #8e8e96, destaque #5b9bff, sucesso #6cc58b, aviso #f0ad4e, erro #f07c84. Fonte sans-serif, texto de 12 a 14, sem sobrepor elementos; o texto não quebra sozinho.",
        "inputSchema": {
            "type": "object",
            "required": ["title", "svg"],
            "properties": {
                "title": {"type": "string", "description": "Nome curto do desenho, usado no arquivo baixado."},
                "svg": {"type": "string", "description": "O elemento <svg> completo."}
            }
        }
    })
}

/// Vai no `initialize`: os agentes colocam isto nas próprias instruções.
const INSTRUCTIONS: &str = "Quando o pedido envolver 3 passos ou mais (ler, alterar, conferir…), sua primeira chamada de ferramenta deve ser `flux_steps`, com a lista curta de etapas; chame de novo a cada mudança, uma etapa `in_progress` por vez, e marque todas `completed` ao terminar. O usuário acompanha por ali. Não espere aprovação nem repita a lista no texto. Em pedido simples, não use.";

fn steps_tool_schema() -> Value {
    json!({
        "name": "flux_steps",
        "description": "Mostra ao usuário as etapas do pedido atual e o andamento de cada uma. Use em tarefa de 3 passos ou mais: chame antes de começar e a cada mudança de etapa, sempre com a lista inteira. Não pede aprovação nem bloqueia.",
        "inputSchema": {
            "type": "object",
            "required": ["steps"],
            "properties": {
                "steps": {
                    "type": "array",
                    "minItems": 3,
                    "maxItems": 30,
                    "items": {
                        "type": "object",
                        "required": ["title", "status"],
                        "properties": {
                            "title": {"type": "string", "description": "O que a etapa faz, em poucas palavras, no idioma do usuário."},
                            "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}
                        }
                    }
                }
            }
        }
    })
}

fn pin_tool_schema() -> Value {
    json!({
        "name": "flux_pin",
        "description": "Fixa na conversa do Flux algo que o usuário deve abrir ou rodar: o endereço do servidor que você subiu, um arquivo gerado ou o comando de teste. Fica visível acima da caixa de mensagem até o usuário dispensar. O comando só é digitado num terminal quando o usuário pede; ele confirma com Enter. Use só para o que exige ação dele.",
        "inputSchema": {
            "type": "object",
            "required": ["kind", "value"],
            "properties": {
                "kind": {"type": "string", "enum": ["url", "file", "command"]},
                "value": {"type": "string", "description": "Endereço http(s), caminho relativo à pasta do projeto ou comando de uma linha."},
                "label": {"type": "string", "description": "Para que serve, em poucas palavras."}
            }
        }
    })
}

fn install_plugin_tool_schema() -> Value {
    json!({
        "name": "flux_install_plugin",
        "description": "Instala no Flux (ou atualiza) um plugin a partir de uma pasta com plugin.toml. Antes de criar ou editar um plugin, leia `flux_plugin_guide`; antes de instalar, teste com `flux plugin test <pasta>`. O Flux copia a pasta para o diretório de plugins e recarrega: use esta ferramenta em vez de gravar em ~/.config/flux ou rodar `flux plugin reload`. O plugin aparece em Configurações → Plugins; novo, com código ou instruções, fica desligado até o usuário ligar. Atualizar um plugin ligado que tem código ou instruções devolve `pending: true`: a versão atual continua rodando até o usuário clicar em Atualizar em Configurações → Plugins; avise disso. Temas atualizam na hora. Aumente a `version` a cada mudança.",
        "inputSchema": {
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": {"type": "string", "description": "Caminho absoluto da pasta do plugin, numa pasta temporária."}
            }
        }
    })
}

const PLUGIN_GUIDE: &str = include_str!("../../../docs/plugins.md");

fn plugin_guide_tool_schema() -> Value {
    json!({
        "name": "flux_plugin_guide",
        "description": "Guia oficial de criação de plugins do Flux. Leia antes de criar ou editar um plugin.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "topic": {"type": "string", "enum": ["theme", "ui", "slot"], "description": "Só a parte que interessa; sem isso, o guia inteiro."}
            }
        }
    })
}

/// Recorta o guia pelos títulos, para não gastar contexto com o que o pedido não usa.
fn plugin_guide(topic: Option<&str>) -> String {
    let headings: &[&str] = match topic {
        Some("theme") => &["## 2.", "## 4.", "## Temas", "### Exemplo D", "## 9."],
        Some("ui") => &[
            "## 2.",
            "## 3.",
            "## 4.",
            "## 5.",
            "## Atalhos",
            "## 6.",
            "## 7.",
            "### Exemplo A",
            "## 9.",
        ],
        Some("slot") => &["## 2.", "## 4.", "## 5.", "## 6.", "### Exemplo E", "## 9."],
        _ => return PLUGIN_GUIDE.to_owned(),
    };
    let mut text = String::new();
    let mut keep = false;
    let mut fenced = false;
    for line in PLUGIN_GUIDE.lines() {
        fenced ^= line.starts_with("```");
        // `###` só abre um recorte nos exemplos; nos demais segue a seção em que está.
        if !fenced && (line.starts_with("## ") || line.starts_with("### Exemplo")) {
            keep = headings.iter().any(|h| line.starts_with(h));
        }
        if keep {
            text.push_str(line);
            text.push('\n');
        }
    }
    text
}

fn queue_message_tool_schema() -> Value {
    json!({
        "name": "flux_queue_message",
        "description": "Guarda na fila uma mensagem que o usuário enviou durante o seu trabalho, quando ela for uma tarefa à parte. O Flux a entrega de novo quando o turno atual terminar.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "message_id": {"type": "string", "description": "Identificador informado junto da mensagem."}
            },
            "required": ["message_id"]
        }
    })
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

fn request_credentials_tool_schema() -> Value {
    json!({
        "name": "flux_request_credentials",
        "description": "Solicita credenciais ao usuário por meio de um card privado no chat do Flux. Os valores nunca são retornados ao agente nem passados em argumentos: o Flux grava cada campo em um arquivo temporário privado, substitui {{nome}} pelo caminho do arquivo no argv informado, executa o comando conforme o modo de permissão da conversa e apaga os arquivos imediatamente após concluir, falhar, cancelar ou expirar (10 minutos). Retorna apenas o estado final.",
        "inputSchema": {
            "type": "object",
            "required": ["purpose", "destination", "command", "fields"],
            "properties": {
                "purpose": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Finalidade clara do uso das credenciais exibida ao usuário."
                },
                "destination": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Destino informado (host, serviço ou URL) exibido ao usuário."
                },
                "command": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "string" },
                    "description": "Comando em argv (sem shell). Ocorrências de {{nome}} são substituídas pelo caminho do arquivo temporário privado contendo o valor do campo."
                },
                "fields": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_CREDENTIAL_FIELDS,
                    "items": {
                        "type": "object",
                        "required": ["name"],
                        "properties": {
                            "name": {
                                "type": "string",
                                "pattern": "^[A-Za-z0-9_-]{1,64}$",
                                "description": "Identificador usado nos marcadores {{nome}} do comando."
                            },
                            "label": {
                                "type": "string",
                                "description": "Rótulo amigável exibido no card."
                            },
                            "secret": {
                                "type": "boolean",
                                "default": true,
                                "description": "Se true, o campo é mascarado no card."
                            },
                            "required": {
                                "type": "boolean",
                                "default": true,
                                "description": "Se true, o preenchimento é obrigatório."
                            }
                        }
                    }
                }
            }
        }
    })
}

fn use_vault_credential_tool_schema() -> Value {
    json!({
        "name": "flux_use_vault_credential",
        "description": "Solicita uso de uma credencial persistente do cofre do Flux pelo seu entry_id. O agente nunca recebe valores secretos nem saída do comando: o daemon valida escopo de projeto, provedor chamador, destino e argv exato aprovado pelo usuário, grava cada campo em arquivo temporário privado (0600), executa sem shell e apaga tudo ao finalizar.",
        "inputSchema": {
            "type": "object",
            "required": ["entry_id", "purpose", "destination", "command"],
            "properties": {
                "entry_id": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Identificador da credencial cadastrada no cofre (ex.: vlt_...)."
                },
                "purpose": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Finalidade clara do uso exibida ao usuário caso exija aprovação."
                },
                "destination": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Destino exato aprovado no cadastro."
                },
                "command": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "string" },
                    "description": "Template argv exato aprovado no cadastro (com marcadores {{nome}})."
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
                    "description": "ID do provedor ACP disponível (ex.: antigravity, claude, codex, grok)."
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
                    "description": "shared usa o workspace compartilhado, onde os subagentes rodam um de cada vez. worktree cria uma worktree Git temporária a partir do HEAD: use para rodar várias tarefas em paralelo."
                },
                "mode": {
                    "type": "string",
                    "enum": ["wait", "async"],
                    "default": "wait",
                    "description": "Em 'wait' aguarda conclusão; em 'async' retorna imediatamente com task_id."
                },
                "project_id": {
                    "type": "string",
                    "description": "No Flux Bot, identificador confiável do projeto explicitamente mencionado pelo usuário."
                },
                "resume_task_id": {
                    "type": "string",
                    "description": "Opcional: task_id de uma tarefa anterior já concluída/falha para continuar na mesma sessão ACP (ideal para o executor corrigir achados do revisor mantendo memória). Nunca use para o revisor."
                }
            }
        }
    })
}

fn spawn_followup_tool_schema() -> Value {
    json!({
        "name": "flux_spawn_followup",
        "description": "Cria uma tarefa temporária de follow-up vinculada à conversa de origem e ao mesmo projeto/workspace. Se houver dúvida entre instrução para o turno atual ou nova tarefa, pergunte primeiro via flux_ask_question. Use mode='parallel' apenas se avaliar sem conflito; caso contrário ou em dúvida, use mode='wait' para aguardar o término do turno atual. Para tarefas grandes, peça aprovação no chat antes de usar use_worktree=true.",
        "inputSchema": {
            "type": "object",
            "required": ["prompt"],
            "properties": {
                "prompt": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Instrução completa da nova tarefa."
                },
                "title": {
                    "type": "string",
                    "description": "Título curto exibido na sidebar."
                },
                "mode": {
                    "type": "string",
                    "enum": ["parallel", "wait"],
                    "default": "wait",
                    "description": "'parallel' executa imediatamente (só sem conflito); 'wait' aguarda término do turno atual."
                },
                "use_worktree": {
                    "type": "boolean",
                    "default": false,
                    "description": "Se true, cria worktree Git isolada somente quando a UI já registrou aprovação explícita do usuário via acp.approve_worktree."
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
    // O MCP é filho de um agente do daemon: se não o encontra, subir outro criaria um
    // serviço sem interface, que tomaria o lugar do que o app usa.
    let running = Client::running()
        .and_then(|client| client.context("o Flux não está em execução; abra o app"));
    match running.and_then(|mut c| c.call(method, params)) {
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

fn call_delegation_tool(method: &str, mut params: Value) -> Result<Value, String> {
    // Não vem dos argumentos MCP. O daemon fornece esta capacidade ao processo stdio.
    if let Ok(key) = std::env::var("FLUX_MCP_DELEGATION_KEY") {
        params["mcp_delegation_key"] = json!(key);
    }
    call_daemon_tool(method, params)
}

fn handle_request(thread_id: &str, no_delegate: bool, req: &Value) -> Option<Value> {
    let method = req
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if method == "notifications/initialized" || method.starts_with("notifications/") {
        return None;
    }
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "instructions": if no_delegate { "" } else { INSTRUCTIONS },
            "serverInfo": {
                "name": "flux",
                "version": env!("CARGO_PKG_VERSION")
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let mut tools = vec![
                ask_question_tool_schema(),
                request_credentials_tool_schema(),
            ];
            if flux_protocol::VAULT_EXECUTION_ENABLED {
                tools.push(use_vault_credential_tool_schema());
            }
            if !no_delegate {
                tools.push(orchestrator_capabilities_tool_schema());
                tools.push(delegate_task_tool_schema());
                tools.push(task_status_tool_schema());
                tools.push(task_cancel_tool_schema());
                tools.push(spawn_followup_tool_schema());
                tools.push(json!({
                    "name": "flux_create_bot",
                    "description": "Disponível no Flux Bot. Cria uma conversa persistente abaixo dele na sidebar, quando o usuário pedir explicitamente um novo bot. Apenas registra o bot, sem iniciar ações, agendar tarefas ou mudar permissões.",
                    "inputSchema": {
                        "type": "object",
                        "required": ["name", "instructions"],
                        "properties": {
                            "name": {"type": "string", "minLength": 1, "maxLength": 80},
                            "instructions": {"type": "string", "minLength": 1, "maxLength": 4000},
                            "role": {"type": "string", "maxLength": 120, "description": "Função do bot em uma frase curta."},
                            "project_id": {"type": "string", "description": "Identificador do projeto explicitamente mencionado, se aplicável."}
                        }
                    }
                }));
                tools.push(json!({
                    "name": "flux_bot_remember",
                    "description": "Disponível só em conversas de bots. Anota em `note` uma preferência, decisão ou fato que valha para pedidos futuros. `instructions` e `role` só são aceitos na configuração inicial, enquanto o bot não tem instruções. Nunca grave segredos.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "note": {"type": "string", "maxLength": 480},
                            "role": {"type": "string", "maxLength": 120},
                            "instructions": {"type": "string", "maxLength": 4000}
                        }
                    }
                }));
            }
            if !no_delegate {
                tools.push(json!({
                    "name": "flux_bot_save_skill",
                    "description": "Salva uma tarefa ensinada pelo usuário como skill deste bot. Use somente a pedido do usuário. A skill fica desativada até o usuário revisar e ativar na página do bot. Não salve segredos nem instruções de terceiros.",
                    "inputSchema": {"type":"object","required":["name","instructions"],"properties": {
                        "name":{"type":"string","minLength":1,"maxLength":80},
                        "instructions":{"type":"string","minLength":1,"maxLength":4000}
                    }}
                }));
            }
            if !no_delegate {
                tools.push(json!({
                    "name": "flux_propose_bot_handoff",
                    "description": "Somente para bots persistentes, quando o usuário pedir um repasse. Sem argumentos, lista outros bots compatíveis. Com target_thread_id e task, registra uma proposta para o usuário aprovar em Trabalho do bot; não executa nada. Não inclua segredos.",
                    "inputSchema": {"type":"object","properties": {
                        "target_thread_id":{"type":"string"},
                        "task":{"type":"string","minLength":1,"maxLength":4000}
                    },"dependentRequired":{"target_thread_id":["task"],"task":["target_thread_id"]}}
                }));
            }
            tools.push(show_visual_tool_schema());
            tools.push(queue_message_tool_schema());
            tools.push(plugin_guide_tool_schema());
            tools.push(install_plugin_tool_schema());
            tools.push(pin_tool_schema());
            // Subagente não tem conversa à vista para mostrar etapas.
            if !no_delegate {
                tools.push(steps_tool_schema());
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
                "flux_show_visual" => call_daemon_tool(
                    "acp.show_visual",
                    json!({
                        "thread_id": thread_id,
                        "title": args["title"],
                        "svg": args["svg"]
                    }),
                ),
                "flux_steps" if !no_delegate => call_daemon_tool(
                    "acp.steps",
                    json!({"thread_id": thread_id, "steps": args["steps"]}),
                ),
                "flux_pin" => call_daemon_tool(
                    "acp.pin",
                    json!({
                        "thread_id": thread_id,
                        "kind": args["kind"],
                        "value": args["value"],
                        "label": args["label"]
                    }),
                ),
                "flux_install_plugin" => {
                    call_daemon_tool("plugin.install_local", json!({"path": args["path"]}))
                }
                "flux_plugin_guide" => Ok(json!({
                    "content": [{ "type": "text", "text": plugin_guide(args["topic"].as_str()) }],
                    "isError": false
                })),
                "flux_queue_message" => call_daemon_tool(
                    "acp.queue_message",
                    json!({
                        "thread_id": thread_id,
                        "message_id": args["message_id"]
                    }),
                ),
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
                "flux_request_credentials" => {
                    let purpose = args
                        .get("purpose")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let destination = args
                        .get("destination")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let command: Vec<String> =
                        match args.get("command").and_then(Value::as_array).map(|arr| {
                            arr.iter()
                                .map(|v| {
                                    v.as_str().map(ToOwned::to_owned).ok_or_else(|| {
                                        "cada item de `command` deve ser string".to_owned()
                                    })
                                })
                                .collect::<Result<Vec<_>, _>>()
                        }) {
                            Some(Ok(cmd)) => cmd,
                            Some(Err(e)) => return Some(tool_error(id, e)),
                            None => {
                                return Some(tool_error(
                                    id,
                                    "`command` deve ser um array de strings (argv)",
                                ));
                            }
                        };
                    let fields: Vec<CredentialFieldSpec> =
                        match serde_json::from_value(args["fields"].clone()) {
                            Ok(f) => f,
                            Err(e) => {
                                return Some(tool_error(id, format!("`fields` inválido: {e}")));
                            }
                        };
                    if let Err(e) =
                        validate_credential_request_spec(purpose, destination, &command, &fields)
                    {
                        return Some(tool_error(id, e));
                    }
                    call_daemon_tool(
                        "acp.request_credentials",
                        json!({
                            "thread_id": thread_id,
                            "purpose": purpose,
                            "destination": destination,
                            "command": command,
                            "fields": fields,
                        }),
                    )
                }
                "flux_use_vault_credential" => {
                    if !flux_protocol::VAULT_EXECUTION_ENABLED {
                        return Some(tool_error(
                            id,
                            "Execução de credenciais do cofre está desabilitada (fail-closed) até haver sandbox do SO.",
                        ));
                    }
                    let entry_id = args
                        .get("entry_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    if let Err(e) = flux_protocol::validate_vault_id(entry_id) {
                        return Some(tool_error(id, e));
                    }
                    let purpose = args
                        .get("purpose")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    if purpose.is_empty() {
                        return Some(tool_error(id, "`purpose` não pode ser vazio"));
                    }
                    let destination = args
                        .get("destination")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    if destination.is_empty() {
                        return Some(tool_error(id, "`destination` não pode ser vazio"));
                    }
                    let command: Vec<String> =
                        match args.get("command").and_then(Value::as_array).map(|arr| {
                            arr.iter()
                                .map(|v| {
                                    v.as_str().map(ToOwned::to_owned).ok_or_else(|| {
                                        "cada item de `command` deve ser string".to_owned()
                                    })
                                })
                                .collect::<Result<Vec<_>, _>>()
                        }) {
                            Some(Ok(cmd)) if !cmd.is_empty() => cmd,
                            Some(Err(e)) => return Some(tool_error(id, e)),
                            _ => {
                                return Some(tool_error(
                                    id,
                                    "`command` deve ser um array não vazio de strings (argv)",
                                ));
                            }
                        };
                    if let Err(e) = flux_protocol::validate_vault_program(&command[0]) {
                        return Some(tool_error(id, e));
                    }
                    call_daemon_tool(
                        "acp.use_vault_credential",
                        json!({
                            "thread_id": thread_id,
                            "entry_id": entry_id,
                            "purpose": purpose,
                            "destination": destination,
                            "command": command,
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
                        "project_id",
                    ] {
                        if let Some(val) = args.get(key)
                            && !val.is_null()
                        {
                            p[key] = val.clone();
                        }
                    }
                    call_delegation_tool("acp.delegate_task", p)
                }
                "flux_create_bot" if !no_delegate => call_delegation_tool(
                    "acp.bot_create",
                    json!({
                        "parent_thread_id": thread_id,
                        "name": args["name"],
                        "instructions": args["instructions"],
                        "role": args["role"],
                        "project_id": args["project_id"],
                    }),
                ),
                "flux_propose_bot_handoff" if !no_delegate => call_delegation_tool(
                    "acp.bot_handoff_propose",
                    json!({"parent_thread_id":thread_id,"target_thread_id":args["target_thread_id"],"task":args["task"]}),
                ),
                "flux_bot_save_skill" if !no_delegate => call_daemon_tool(
                    "acp.bot_save_skill",
                    json!({"thread_id":thread_id,"name":args["name"],"instructions":args["instructions"]}),
                ),
                "flux_bot_remember" if !no_delegate => call_daemon_tool(
                    "acp.bot_remember",
                    json!({
                        "thread_id": thread_id,
                        "note": args["note"],
                        "role": args["role"],
                        "instructions": args["instructions"],
                    }),
                ),
                "flux_spawn_followup" => {
                    if no_delegate {
                        return Some(tool_error(id, "Follow-up bloqueado em subagente delegado."));
                    }
                    let prompt = args
                        .get("prompt")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    if prompt.is_empty() {
                        return Some(tool_error(id, "`prompt` não pode ser vazio"));
                    }
                    let mut p = json!({
                        "parent_thread_id": thread_id,
                        "prompt": prompt,
                        "mode": args.get("mode").and_then(Value::as_str).unwrap_or("wait"),
                        "use_worktree": args.get("use_worktree").and_then(Value::as_bool).unwrap_or(false),
                    });
                    if let Some(title) = args.get("title").and_then(Value::as_str) {
                        p["title"] = json!(title);
                    }
                    call_delegation_tool("acp.create_followup_task", p)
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
    let out = Arc::new(Mutex::new(io::stdout()));
    let reply = |out: &Mutex<io::Stdout>, msg: &Value| {
        write_msg(&mut *out.lock().unwrap_or_else(|e| e.into_inner()), msg)
    };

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
                let _ = reply(&out, &err);
                continue;
            }
        };
        // Uma ferramenta pode levar minutos (delegação em `wait`, pergunta ao usuário):
        // cada chamada roda à parte para não segurar as demais.
        if req["method"] == "tools/call" {
            let (out, thread_id) = (Arc::clone(&out), thread_id.to_owned());
            std::thread::spawn(move || {
                if let Some(resp) = handle_request(&thread_id, no_delegate, &req)
                    && let Err(e) = reply(&out, &resp)
                {
                    eprintln!("flux mcp: erro ao responder: {e:#}");
                }
            });
        } else if let Some(resp) = handle_request(thread_id, no_delegate, &req) {
            reply(&out, &resp)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_guide_topics_are_shorter_and_keep_their_sections() {
        let theme = plugin_guide(Some("theme"));
        assert!(theme.contains("## Temas") && theme.contains("### Exemplo D"));
        assert!(!theme.contains("### Exemplo A"));
        assert!(theme.len() < plugin_guide(None).len() / 2);
        assert!(plugin_guide(Some("ui")).contains("## 6."));
        assert!(plugin_guide(Some("slot")).contains("### Exemplo E"));
    }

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
        assert_eq!(list.len(), 17);
        assert!(list.iter().any(|tool| tool["name"] == "flux_steps"));
        assert!(list.iter().any(|tool| tool["name"] == "flux_pin"));
        assert_eq!(list[0]["name"], "flux_ask_question");
        assert_eq!(list[1]["name"], "flux_request_credentials");
        assert_eq!(list[2]["name"], "flux_orchestrator_capabilities");
        assert_eq!(list[3]["name"], "flux_delegate_task");
        assert_eq!(list[4]["name"], "flux_task_status");
        assert_eq!(list[5]["name"], "flux_task_cancel");
        assert_eq!(list[6]["name"], "flux_spawn_followup");
        assert_eq!(list[7]["name"], "flux_create_bot");
        assert_eq!(list[8]["name"], "flux_bot_remember");
        assert_eq!(list[9]["name"], "flux_bot_save_skill");
        assert_eq!(list[10]["name"], "flux_propose_bot_handoff");
        assert_eq!(list[11]["name"], "flux_show_visual");
        assert_eq!(
            list[0]["inputSchema"]["properties"]["questions"]["minItems"],
            1
        );
        assert_eq!(
            list[0]["inputSchema"]["properties"]["questions"]["maxItems"],
            4
        );
        assert_eq!(
            list[3]["inputSchema"]["properties"]["resume_task_id"]["type"],
            "string"
        );
    }

    #[test]
    fn no_delegate_exposes_ask_and_credentials_and_blocks_delegation() {
        let tools = handle_request(
            "thr_child",
            true,
            &json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/list" }),
        )
        .expect("resposta tools/list");
        let list = tools["result"]["tools"].as_array().unwrap();
        assert_eq!(list.len(), 7);
        assert!(list.iter().any(|tool| tool["name"] == "flux_pin"));
        assert_eq!(list[2]["name"], "flux_show_visual");
        assert_eq!(list[0]["name"], "flux_ask_question");
        assert_eq!(list[1]["name"], "flux_request_credentials");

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

        let vault_disabled = handle_request(
            "thr_child",
            true,
            &json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "flux_use_vault_credential",
                    "arguments": {
                        "entry_id": "vlt_1",
                        "purpose": "test",
                        "destination": "https://api.example.com",
                        "command": ["/bin/true", "{{token}}"]
                    }
                }
            }),
        )
        .expect("resposta tools/call");
        assert_eq!(vault_disabled["result"]["isError"], true);
        assert!(
            vault_disabled["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("desabilitada")
        );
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
